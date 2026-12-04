mod paths;

use std::collections::HashSet;

use dove_core::{Account, AccountId, Mailbox, MailboxId, MailboxRole, RoleSource, ServerConfig, settle_roles};
use rusqlite::{Connection, params};

pub use paths::Paths;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not determine the user's data directory")]
    NoDataDir,
    #[error("invalid database schema version: {0}")]
    InvalidSchemaVersion(i64),
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchemaVersion {
        found: usize,
        supported: usize,
    },
}

const MIGRATIONS: &[&str] = &["
    CREATE TABLE accounts (
        id        INTEGER PRIMARY KEY,
        name      TEXT NOT NULL,
        email     TEXT NOT NULL,
        username  TEXT NOT NULL,
        imap_host TEXT NOT NULL,
        imap_port INTEGER NOT NULL
    );
    CREATE TABLE mailboxes (
        id           INTEGER PRIMARY KEY,
        account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        name         TEXT NOT NULL,
        delimiter    TEXT,
        role         TEXT NOT NULL,
        role_source  TEXT NOT NULL,
        uid_validity INTEGER,
        unread       INTEGER NOT NULL DEFAULT 0,
        total        INTEGER NOT NULL DEFAULT 0,
        UNIQUE (account_id, name)
    );
"];

pub struct Store {
    conn: Connection,
}

impl Store {
    /// # Errors
    ///
    /// Returns an error if the data directories cannot be created, the database cannot be opened, or database initialization or migration fails.
    pub fn open(paths: &Paths) -> Result<Self, Error> {
        paths.ensure_dirs()?;
        Self::init(Connection::open(paths.database())?)
    }

    /// # Errors
    ///
    /// Returns an error if the in-memory database cannot be opened or initialized, or if a database migration fails.
    pub fn open_in_memory() -> Result<Self, Error> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, Error> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;

        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;

        let version_index = usize::try_from(version).map_err(|_| Error::InvalidSchemaVersion(version))?;

        if version_index > MIGRATIONS.len() {
            return Err(Error::UnsupportedSchemaVersion {
                found: version_index,
                supported: MIGRATIONS.len(),
            });
        }

        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version_index) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;

            let next_version = i64::try_from(i + 1).expect("migration count must fit in SQLite's user_version");

            tx.pragma_update(None, "user_version", next_version)?;
            tx.commit()?;
        }

        Ok(Self { conn })
    }

    /// # Errors
    ///
    /// Returns an error if the account cannot be inserted into the database.
    pub fn add_account(
        &mut self,
        name: &str,
        email: &str,
        username: &str,
        imap: &ServerConfig,
    ) -> Result<Account, Error> {
        self.conn.execute(
            "INSERT INTO accounts (name, email, username, imap_host, imap_port)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![name, email, username, imap.host, imap.port],
        )?;
        Ok(Account {
            id: AccountId(self.conn.last_insert_rowid()),
            name: name.to_owned(),
            email: email.to_owned(),
            username: username.to_owned(),
            imap: imap.clone(),
        })
    }

    /// # Errors
    ///
    /// Returns an error if the database query fails or a stored account
    /// cannot be converted into an [`Account`].
    pub fn accounts(&self) -> Result<Vec<Account>, Error> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, email, username, imap_host, imap_port FROM accounts ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(Account {
                id: AccountId(r.get(0)?),
                name: r.get(1)?,
                email: r.get(2)?,
                username: r.get(3)?,
                imap: ServerConfig {
                    host: r.get(4)?,
                    port: r.get(5)?,
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// # Errors
    ///
    /// Returns an error if the account cannot be deleted from the database.
    pub fn delete_account(&mut self, id: AccountId) -> Result<(), Error> {
        self.conn.execute("DELETE FROM accounts WHERE id = ?1", [id.0])?;
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error if the database query fails or a stored mailbox
    /// contains values that cannot be converted into the corresponding
    /// mailbox fields.
    pub fn mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>, Error> {
        load_mailboxes(&self.conn, account)
    }

    /// # Errors
    ///
    /// Returns an error if the database transaction or any of its queries or updates fails.
    pub fn sync_mailboxes(&mut self, account: AccountId, incoming: &[Mailbox]) -> Result<Vec<Mailbox>, Error> {
        let tx = self.conn.transaction()?;

        let keep: HashSet<&str> = incoming.iter().map(|m| m.name.as_str()).collect();
        let stored: Vec<(i64, String)> = {
            let mut stmt = tx.prepare("SELECT id, name FROM mailboxes WHERE account_id = ?1")?;
            stmt.query_map([account.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
        };
        for (id, name) in stored {
            if !keep.contains(name.as_str()) {
                tx.execute("DELETE FROM mailboxes WHERE id = ?1", [id])?;
            }
        }

        for m in incoming {
            tx.execute(
                "INSERT INTO mailboxes
                    (account_id, name, delimiter, role, role_source, uid_validity, unread, total)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (account_id, name) DO UPDATE SET
                    delimiter    = excluded.delimiter,
                    role         = CASE WHEN mailboxes.role_source = 'user'
                                        THEN mailboxes.role ELSE excluded.role END,
                    role_source  = CASE WHEN mailboxes.role_source = 'user'
                                        THEN mailboxes.role_source ELSE excluded.role_source END,
                    uid_validity = excluded.uid_validity,
                    unread       = excluded.unread,
                    total        = excluded.total",
                params![
                    account.0,
                    m.name,
                    m.delimiter.map(String::from),
                    role_str(m.role),
                    source_str(m.role_source),
                    m.uid_validity,
                    m.unread,
                    m.total
                ],
            )?;
        }

        let list = settle_stored_roles(&tx, account)?;
        tx.commit()?;
        Ok(list)
    }

    /// # Errors
    ///
    /// Returns an error if the database operations fail or the mailbox with the given ID does not exist.
    pub fn set_role(&mut self, mailbox: MailboxId, role: MailboxRole) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE mailboxes SET role = ?1, role_source = 'user' WHERE id = ?2",
            params![role_str(role), mailbox.0],
        )?;
        let account: i64 = tx.query_row("SELECT account_id FROM mailboxes WHERE id = ?1", [mailbox.0], |r| r.get(0))?;
        settle_stored_roles(&tx, AccountId(account))?;
        tx.commit()?;
        Ok(())
    }
}

fn settle_stored_roles(conn: &Connection, account: AccountId) -> Result<Vec<Mailbox>, Error> {
    let mut list = load_mailboxes(conn, account)?;
    let before: Vec<MailboxRole> = list.iter().map(|m| m.role).collect();
    settle_roles(&mut list);
    for (m, old) in list.iter().zip(before) {
        if m.role != old {
            conn.execute("UPDATE mailboxes SET role = ?1 WHERE id = ?2", params![role_str(m.role), m.id.0])?;
        }
    }
    Ok(list)
}

fn load_mailboxes(conn: &Connection, account: AccountId) -> Result<Vec<Mailbox>, Error> {
    let mut stmt = conn.prepare(
        "SELECT id, name, delimiter, role, role_source, uid_validity, unread, total
         FROM mailboxes WHERE account_id = ?1 ORDER BY id",
    )?;
    let rows = stmt.query_map([account.0], |r| {
        let delimiter: Option<String> = r.get(2)?;
        let role: String = r.get(3)?;
        let source: String = r.get(4)?;
        Ok(Mailbox {
            id: MailboxId(r.get(0)?),
            account,
            name: r.get(1)?,
            delimiter: delimiter.and_then(|d| d.chars().next()),
            role: role_parse(&role).ok_or_else(|| bad_value(3, &role))?,
            role_source: source_parse(&source).ok_or_else(|| bad_value(4, &source))?,
            uid_validity: r.get(5)?,
            unread: r.get(6)?,
            total: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn bad_value(column: usize, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        format!("unknown value {value:?}").into(),
    )
}

fn role_str(role: MailboxRole) -> &'static str {
    match role {
        MailboxRole::Inbox => "inbox",
        MailboxRole::Drafts => "drafts",
        MailboxRole::Sent => "sent",
        MailboxRole::Trash => "trash",
        MailboxRole::Junk => "junk",
        MailboxRole::Archive => "archive",
        MailboxRole::Templates => "templates",
        MailboxRole::Other => "other",
    }
}

fn role_parse(s: &str) -> Option<MailboxRole> {
    Some(match s {
        "inbox" => MailboxRole::Inbox,
        "drafts" => MailboxRole::Drafts,
        "sent" => MailboxRole::Sent,
        "trash" => MailboxRole::Trash,
        "junk" => MailboxRole::Junk,
        "archive" => MailboxRole::Archive,
        "templates" => MailboxRole::Templates,
        "other" => MailboxRole::Other,
        _ => return None,
    })
}

fn source_str(source: RoleSource) -> &'static str {
    match source {
        RoleSource::User => "user",
        RoleSource::Server => "server",
    }
}

fn source_parse(s: &str) -> Option<RoleSource> {
    match s {
        "user" => Some(RoleSource::User),
        "server" => Some(RoleSource::Server),
        _ => None,
    }
}
