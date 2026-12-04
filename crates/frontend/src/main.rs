use std::collections::{HashMap, HashSet};

use dove_backend::{Client, Command, Event, Events, Secret};
use dove_core::{Account, AccountId, Mailbox, MailboxRole, ServerConfig};
use dove_store::Paths;
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Task, Window,
    WindowOptions, div, px,
};
use gpui_component::notification::NotificationType;
use gpui_component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{
    ActiveTheme as _, Root, Theme, ThemeMode, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
};
use gpui_component::{Sizable as _, h_flex, v_flex};
use gpui_kit_assets::{Assets, IconName};
use gpui_platform::application;

#[derive(Clone)]
struct AddAccountForm {
    email: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    password: Entity<InputState>,
}

struct Frontend {
    client: Client,
    accounts: Vec<Account>,
    mailboxes: HashMap<AccountId, Vec<Mailbox>>,
    syncing: HashSet<AccountId>,
    form: AddAccountForm,

    loaded: bool,
    _events: Task<()>,
}

impl AddAccountForm {
    fn new(window: &mut Window, cx: &mut Context<Frontend>) -> Self {
        Self {
            email: cx.new(|cx| InputState::new(window, cx).placeholder("you@example.com")),
            host: cx.new(|cx| InputState::new(window, cx).placeholder("imap.example.com")),
            port: cx.new(|cx| InputState::new(window, cx).default_value("993")),
            password: cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Password")),
        }
    }

    fn clear(&self, window: &mut Window, cx: &mut Context<Frontend>) {
        for input in [&self.email, &self.host, &self.password] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.port.update(cx, |input, cx| input.set_value("993", window, cx));
    }
}

impl Frontend {
    fn new(client: Client, events: Events, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let form = AddAccountForm::new(window, cx);

        let pump = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let handled = this.update_in(cx, |this, window, cx| this.on_event(event, window, cx));

                if handled.is_err() {
                    break;
                }
            }
        });

        client.send(Command::Load);

        Self {
            client,
            accounts: Vec::new(),
            mailboxes: HashMap::new(),
            syncing: HashSet::new(),
            form,
            loaded: false,
            _events: pump,
        }
    }

    fn on_event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Ready => {
                self.loaded = true;

                for account in &self.accounts {
                    self.client.send(Command::RefreshFolders(account.id));
                }
            },

            Event::Accounts(accounts) => {
                let added = self.loaded && accounts.len() > self.accounts.len();

                let ids: HashSet<_> = accounts.iter().map(|a| a.id).collect();

                self.mailboxes.retain(|id, _| ids.contains(id));
                self.accounts = accounts;

                if added {
                    self.form.clear(window, cx);
                }
            },

            Event::SyncStarted(id) => {
                self.syncing.insert(id);
            },

            Event::Mailboxes { account, mailboxes } => {
                self.syncing.remove(&account);
                self.mailboxes.insert(account, mailboxes);
            },

            Event::Error { account, message } => {
                if let Some(id) = account {
                    self.syncing.remove(&id);
                }

                window.push_notification(
                    (gpui_component::notification::NotificationType::Error, SharedString::from(message)),
                    cx,
                );
            },
        }

        cx.notify();
    }

    fn open_add_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.clone();
        let client = self.client.clone();

        window.open_dialog(cx, move |dialog, _, _| {
            let (submit_form, submit_client) = (form.clone(), client.clone());
            dialog.title("Add account").child(
                v_flex()
                    .gap_2()
                    .child(field("Email", Input::new(&form.email)))
                    .child(field("IMAP server", Input::new(&form.host)))
                    .child(field("Port", Input::new(&form.port)))
                    .child(field("Password", Input::new(&form.password).mask_toggle()))
                    .child(
                        Button::new("add-account-submit")
                            .primary()
                            .label("Add")
                            .on_click(move |_, window, cx| submit(&submit_form, &submit_client, window, cx)),
                    ),
            )
        });
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut accounts: Vec<SidebarMenuItem> =
            self.accounts.iter().map(|account| self.render_account(account)).collect();

        if accounts.is_empty() {
            accounts.push(SidebarMenuItem::new("No accounts yet").disable(true));
        }

        Sidebar::new("sidebar")
            .w(px(280.))
            .h_full()
            .child(SidebarMenu::new().children(accounts))
            .footer(
                h_flex()
                    .w_full()
                    .justify_center()
                    .child(Button::new("add-account").label("Add account").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.open_add_dialog(window, cx);
                        },
                    ))),
            )
    }

    fn render_account(&self, account: &Account) -> SidebarMenuItem {
        let id = account.id;
        let syncing = self.syncing.contains(&id);

        let mut folders = self.mailboxes.get(&id).cloned().unwrap_or_default();
        folders.sort_by_key(|m| (role_rank(m.role), m.name.clone()));

        let items: Vec<_> = folders
            .into_iter()
            .map(|mailbox| {
                let unread = mailbox.unread;
                let item = SidebarMenuItem::new(folder_title(&mailbox));

                if unread > 0 {
                    item.suffix(move |_, cx| {
                        h_flex()
                            .items_center()
                            .justify_center()
                            .h(px(20.))
                            .px_2()
                            .rounded_full()
                            .bg(cx.theme().button_hover)
                            .text_color(cx.theme().muted_foreground)
                            .text_xs()
                            .child(unread.to_string())
                    })
                } else {
                    item
                }
            })
            .collect();

        let client = self.client.clone();
        let button_id = SharedString::from(format!("refresh-{}", id.0));
        let refresh_id = id;

        SidebarMenuItem::new(account.email.clone())
            .children(items)
            .default_open(true)
            .suffix(move |_, _| {
                let content = if syncing {
                    Spinner::new().icon(IconName::RotateCw).small().into_any_element()
                } else {
                    let client = client.clone();
                    let account_id = refresh_id;

                    Button::new(button_id.clone())
                        .ghost()
                        .compact()
                        .icon(IconName::RotateCw)
                        .small()
                        .tooltip("Refresh folders")
                        .accessibility_label("Refresh folders")
                        .on_click(move |_, _, _| {
                            client.send(Command::RefreshFolders(account_id));
                        })
                        .into_any_element()
                };

                h_flex().size(px(28.)).flex_shrink_0().items_center().justify_center().child(content)
            })
    }
}

impl Render for Frontend {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.render_sidebar(cx);
        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(sidebar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_color(cx.theme().muted_foreground)
                    .child("Messages will appear here"),
            )
    }
}

fn submit(form: &AddAccountForm, client: &Client, window: &mut Window, cx: &mut App) {
    let email = form.email.read(cx).value().trim().to_string();
    let host = form.host.read(cx).value().trim().to_string();
    let port = form.port.read(cx).value().trim().to_string();
    let password = form.password.read(cx).value().to_string();

    if email.is_empty() || host.is_empty() || password.is_empty() {
        window.push_notification((NotificationType::Warning, "Fill in email, server and password."), cx);
        return;
    }
    let Ok(port) = port.parse::<u16>() else {
        window.push_notification((NotificationType::Warning, "The port must be a number."), cx);
        return;
    };

    client.send(Command::AddAccount {
        name: email.clone(),
        username: email.clone(),
        email,
        imap: ServerConfig { host, port },
        password: Secret(password),
    });
    window.close_dialog(cx);
    window.push_notification((NotificationType::Info, "Checking the login…"), cx);
}

fn field(label: &'static str, input: impl IntoElement) -> impl IntoElement {
    v_flex().gap_1().child(div().text_sm().child(label)).child(input)
}

fn folder_title(mailbox: &Mailbox) -> String {
    if mailbox.role == MailboxRole::Inbox {
        return "Inbox".into();
    }
    match mailbox.delimiter {
        Some(d) => mailbox.name.rsplit(d).next().unwrap_or(&mailbox.name).to_string(),
        None => mailbox.name.clone(),
    }
}

fn role_rank(role: MailboxRole) -> u8 {
    match role {
        MailboxRole::Inbox => 0,
        MailboxRole::Drafts => 1,
        MailboxRole::Sent => 2,
        MailboxRole::Archive => 3,
        MailboxRole::Junk => 4,
        MailboxRole::Trash => 5,
        MailboxRole::Templates => 6,
        MailboxRole::Other => 7,
    }
}

fn main() {
    let paths = Paths::default_location().expect("no data directory");
    let (client, events) = dove_backend::start(&paths).expect("failed to start the backend");

    application().with_assets(Assets).run(move |cx: &mut App| {
        gpui_component::init(cx);

        cx.open_window(WindowOptions::default(), |window, cx| {
            Theme::change(ThemeMode::Dark, None, cx);

            let view = cx.new(|cx| Frontend::new(client, events, window, cx));

            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("failed to open the window");
        cx.activate(true);
    });
}
