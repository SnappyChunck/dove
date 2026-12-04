use std::sync::Arc;

use async_imap::{
    Session,
    types::{Capabilities, NameAttribute},
};
use dove_core::{AccountId, Mailbox, MailboxId, MailboxRole, RoleSource, ServerConfig};
use futures_util::TryStreamExt;
use tokio::net::TcpStream;

use rustls_platform_verifier::BuilderVerifierExt;

use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, pki_types::ServerName},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("IMAP error: {0}")]
    Imap(#[from] async_imap::error::Error),
    #[error("login failed: {0}")]
    Login(async_imap::error::Error),
    #[error("the server closed the connection without a greeting")]
    NoGreeting,
    #[error("Invalid IMAP server hostname")]
    InvalidDnsName(#[from] rustls_pki_types::InvalidDnsNameError),
    #[error("TLS configuration error: {0}")]
    TlsConfig(#[from] tokio_rustls::rustls::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderStatus {
    pub total: u32,
    pub unread: u32,
    pub uid_validity: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    pub name: String,
    pub delimiter: Option<char>,
    pub attributes: Vec<String>,
    pub role: MailboxRole,
    pub role_source: RoleSource,
}

impl RemoteFolder {
    fn from_parts(name: &str, delimiter: Option<&str>, attributes: Vec<String>) -> Self {
        let delimiter = delimiter.and_then(|d| d.chars().next());
        let attrs: Vec<&str> = attributes.iter().map(String::as_str).collect();
        let (role, role_source) = MailboxRole::detect(name, &attrs);
        Self {
            name: name.to_owned(),
            delimiter,
            attributes,
            role,
            role_source,
        }
    }

    #[must_use]
    pub fn to_mailbox(&self, id: MailboxId, account: AccountId) -> Mailbox {
        Mailbox {
            id,
            account,
            name: self.name.clone(),
            delimiter: self.delimiter,
            role: self.role,
            role_source: self.role_source,
            uid_validity: None,
            unread: 0,
            total: 0,
        }
    }

    #[must_use]
    pub fn is_selectable(&self) -> bool {
        !self.attributes.iter().any(|a| {
            let a = a.trim_start_matches('\\');
            a.eq_ignore_ascii_case("noselect") || a.eq_ignore_ascii_case("nonexistent")
        })
    }
}

fn attribute_label(attr: &NameAttribute<'_>) -> String {
    match attr {
        NameAttribute::NoInferiors => "\\Noinferiors".into(),
        NameAttribute::NoSelect => "\\Noselect".into(),
        NameAttribute::Marked => "\\Marked".into(),
        NameAttribute::Unmarked => "\\Unmarked".into(),
        NameAttribute::All => "\\All".into(),
        NameAttribute::Archive => "\\Archive".into(),
        NameAttribute::Drafts => "\\Drafts".into(),
        NameAttribute::Flagged => "\\Flagged".into(),
        NameAttribute::Junk => "\\Junk".into(),
        NameAttribute::Sent => "\\Sent".into(),
        NameAttribute::Trash => "\\Trash".into(),
        NameAttribute::Extension(s) => s.to_string(),
        other => format!("{other:?}"), // the enum is non-exhaustive
    }
}

type TlsSession = Session<TlsStream<TcpStream>>;

pub struct Connection {
    session: TlsSession,
    capabilities: Capabilities,
}

impl Connection {
    /// # Errors
    ///
    /// Returns an error if the hostname is invalid, the TCP or TLS connection
    /// fails, the server does not provide a greeting, authentication fails,
    /// or the server capabilities cannot be retrieved.
    pub async fn connect(server: &ServerConfig, username: &str, password: &str) -> Result<Self, Error> {
        let imap_addr = (server.host.as_str(), server.port);

        let config = ClientConfig::builder().with_platform_verifier()?.with_no_client_auth();

        let connector = TlsConnector::from(Arc::new(config));
        let dnsname = ServerName::try_from(server.host.clone()).map_err(Error::InvalidDnsName)?;

        let tcp_stream = TcpStream::connect(imap_addr).await?;
        let tls_stream = connector.connect(dnsname, tcp_stream).await?;

        let mut client = async_imap::Client::new(tls_stream);
        let _greeting = client.read_response().await?.ok_or(Error::NoGreeting)?;

        let (mut session, capabilities) = client
            .login_with_capabilities(username, password)
            .await
            .map_err(|(e, _client)| Error::Login(e))?;

        let capabilities = match capabilities {
            Some(c) => c,
            None => session.capabilities().await?,
        };

        Ok(Self { session, capabilities })
    }

    pub fn has_capability(&self, name: &str) -> bool {
        self.capabilities.has_str(name)
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// # Errors
    ///
    /// Returns an error if the IMAP STATUS command fails or the server response cannot be processed.
    pub async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, Error> {
        let extended = self.has_capability("LIST-EXTENDED") && self.has_capability("SPECIAL-USE");

        let pattern = if extended {
            "\"*\" RETURN (SPECIAL-USE)"
        } else {
            "\"*\""
        };

        let names: Vec<_> = self.session.list(Some(""), Some(pattern)).await?.try_collect().await?;

        Ok(names
            .iter()
            .map(|n| {
                let attrs = n.attributes().iter().map(attribute_label).collect();
                RemoteFolder::from_parts(n.name(), n.delimiter(), attrs)
            })
            .collect())
    }

    /// # Errors
    ///
    /// Returns an error if the IMAP STATUS command fails or the server response cannot be processed.
    pub async fn folder_status(&mut self, name: &str) -> Result<FolderStatus, Error> {
        let m = self.session.status(name, "(MESSAGES UNSEEN UIDVALIDITY)").await?;
        Ok(FolderStatus {
            total: m.exists,
            unread: m.unseen.unwrap_or(0),
            uid_validity: m.uid_validity,
        })
    }

    /// # Errors
    ///
    /// Returns an error if the IMAP logout command fails.
    pub async fn logout(mut self) -> Result<(), Error> {
        self.session.logout().await?;
        Ok(())
    }
}
