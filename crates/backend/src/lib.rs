use std::fmt;

use async_channel::{Receiver, Sender};
use dove_core::{Account, AccountId, Mailbox, MailboxId, ServerConfig};
use dove_imap::Connection;
use dove_store::{Paths, Store};
use serde::{Deserialize, Serialize};

pub type Events = Receiver<Event>;

#[derive(Clone, Serialize, Deserialize)]
pub struct Secret(pub String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    Load,
    AddAccount {
        name: String,
        email: String,
        username: String,
        imap: ServerConfig,
        password: Secret,
    },
    RemoveAccount(AccountId),
    RefreshFolders(AccountId),
}

impl Command {
    fn account(&self) -> Option<AccountId> {
        match self {
            Command::RemoveAccount(id) | Command::RefreshFolders(id) => Some(*id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    Ready,
    Accounts(Vec<Account>),
    SyncStarted(AccountId),
    Mailboxes {
        account: AccountId,
        mailboxes: Vec<Mailbox>,
    },
    Error {
        account: Option<AccountId>,
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] dove_store::Error),
    #[error(transparent)]
    Imap(#[from] dove_imap::Error),
    #[error(transparent)]
    Auth(#[from] dove_auth::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("background task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
    #[error("no saved password for this account")]
    NoPassword,
    #[error("unknown account")]
    NoAccount,
}

#[derive(Clone)]
pub struct Client {
    commands: Sender<Command>,
}

impl Client {
    pub fn send(&self, command: Command) {
        let _ = self.commands.try_send(command);
    }
}

pub fn start(paths: &Paths) -> Result<(Client, Events), Error> {
    let store = Store::open(paths)?;
    let (command_tx, command_rx) = async_channel::unbounded();
    let (event_tx, event_rx) = async_channel::unbounded();

    std::thread::Builder::new()
        .name("dove-backend".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to build the backend runtime");
            runtime.block_on(
                Actor {
                    store,
                    events: event_tx,
                }
                .run(command_rx),
            );
        })?;

    Ok((Client { commands: command_tx }, event_rx))
}

struct Actor {
    store: Store,
    events: Sender<Event>,
}

impl Actor {
    async fn run(mut self, commands: Receiver<Command>) {
        while let Ok(command) = commands.recv().await {
            let account = command.account();
            if let Err(e) = self.dispatch(command).await {
                self.emit(Event::Error {
                    account,
                    message: e.to_string(),
                });
            }
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.try_send(event);
    }

    async fn dispatch(&mut self, command: Command) -> Result<(), Error> {
        match command {
            Command::Load => self.load(),
            Command::AddAccount {
                name,
                email,
                username,
                imap,
                password,
            } => self.add_account(name, email, username, imap, password).await,
            Command::RemoveAccount(id) => self.remove_account(id).await,
            Command::RefreshFolders(id) => self.refresh_folders(id).await,
        }
    }

    fn load(&mut self) -> Result<(), Error> {
        let accounts = self.store.accounts()?;
        self.emit(Event::Accounts(accounts.clone()));
        for account in accounts {
            let mailboxes = self.store.mailboxes(account.id)?;
            self.emit(Event::Mailboxes {
                account: account.id,
                mailboxes,
            });
        }
        self.emit(Event::Ready);
        Ok(())
    }

    async fn add_account(
        &mut self,
        name: String,
        email: String,
        username: String,
        imap: ServerConfig,
        password: Secret,
    ) -> Result<(), Error> {
        let conn = Connection::connect(&imap, &username, &password.0).await?;
        let _ = conn.logout().await;

        let account = self.store.add_account(&name, &email, &username, &imap)?;
        let id = account.id;
        let secret = password.0;
        if let Err(e) = blocking(move || dove_auth::set_password(id, &secret)).await {
            self.store.delete_account(id)?;
            return Err(e);
        }

        self.emit(Event::Accounts(self.store.accounts()?));
        self.refresh_folders(id).await
    }

    async fn remove_account(&mut self, id: AccountId) -> Result<(), Error> {
        blocking(move || dove_auth::delete_password(id)).await?;
        self.store.delete_account(id)?;
        self.emit(Event::Accounts(self.store.accounts()?));
        Ok(())
    }

    async fn refresh_folders(&mut self, id: AccountId) -> Result<(), Error> {
        let account = self
            .store
            .accounts()?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or(Error::NoAccount)?;
        self.emit(Event::SyncStarted(id));

        let password = blocking(move || dove_auth::get_password(id))
            .await?
            .ok_or(Error::NoPassword)?;
        let mut conn = Connection::connect(&account.imap, &account.username, &password).await?;

        let folders = conn.list_folders().await?;
        let mut mailboxes: Vec<Mailbox> = folders
            .iter()
            .map(|f| f.to_mailbox(MailboxId(0), id))
            .collect();
        for (folder, mailbox) in folders.iter().zip(mailboxes.iter_mut()) {
            if folder.is_selectable() {
                let status = conn.folder_status(&folder.name).await?;
                mailbox.total = status.total;
                mailbox.unread = status.unread;
                mailbox.uid_validity = status.uid_validity;
            }
        }
        let _ = conn.logout().await;

        let mailboxes = self.store.sync_mailboxes(id, &mailboxes)?;
        self.emit(Event::Mailboxes {
            account: id,
            mailboxes,
        });
        Ok(())
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, dove_auth::Error> + Send + 'static,
) -> Result<T, Error> {
    Ok(tokio::task::spawn_blocking(f).await??)
}