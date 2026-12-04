use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AccountId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MailboxId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Security {
    Tls,
    StartTls, // TODO: implement StartTls
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    // pub security: Security,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    pub email: String,
    pub username: String,
    pub imap: ServerConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MailboxRole {
    Inbox,
    Drafts,
    Sent,
    Trash,
    Junk,
    Archive,
    Templates,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoleSource {
    User,
    Server,
}

//TODO: Implement name matching
impl MailboxRole {
    #[must_use]
    pub fn from_special_use(attr: &str) -> Option<Self> {
        match attr.to_ascii_lowercase().as_str() {
            "\\drafts" => Some(Self::Drafts),
            "\\sent" => Some(Self::Sent),
            "\\trash" => Some(Self::Trash),
            "\\junk" => Some(Self::Junk),
            "\\archive" => Some(Self::Archive),
            _ => None,
        }
    }

    #[must_use]
    pub fn detect(path: &str, attrs: &[&str]) -> (Self, RoleSource) {
        if path.eq_ignore_ascii_case("INBOX") {
            return (Self::Inbox, RoleSource::Server);
        }
        if let Some(role) = attrs.iter().find_map(|a| Self::from_special_use(a)) {
            (role, RoleSource::Server)
        } else {
            (Self::Other, RoleSource::Server)
        }
    }
}

impl RoleSource {
    fn rank(self) -> u8 {
        match self {
            Self::User => 0,
            Self::Server => 1,
        }
    }
}

pub fn settle_roles(mailboxes: &mut [Mailbox]) {
    let mut best: HashMap<(AccountId, MailboxRole), RoleSource> = HashMap::new();
    for m in mailboxes.iter().filter(|m| m.role != MailboxRole::Other) {
        best.entry((m.account, m.role))
            .and_modify(|b| {
                if m.role_source.rank() < b.rank() {
                    *b = m.role_source;
                }
            })
            .or_insert(m.role_source);
    }
    for m in mailboxes.iter_mut().filter(|m| m.role != MailboxRole::Other) {
        if m.role_source.rank() > best[&(m.account, m.role)].rank() {
            m.role = MailboxRole::Other;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mailbox {
    pub id: MailboxId,
    pub account: AccountId,
    pub name: String,
    pub delimiter: Option<char>,
    pub role: MailboxRole,
    pub role_source: RoleSource,
    pub uid_validity: Option<u32>,
    pub unread: u32,
    pub total: u32,
}
