use dove_core::AccountId;
use keyring::Entry;

const SERVICE: &str = "dove";

#[derive(Debug, thiserror::Error)]
#[error("credential store error: {0}")]
pub struct Error(#[from] keyring::Error);

fn entry(account: AccountId) -> Result<Entry, Error> {
    Ok(Entry::new(SERVICE, &format!("imap-{}", account.0))?)
}

pub fn set_password(account: AccountId, password: &str) -> Result<(), Error> {
    Ok(entry(account)?.set_password(password)?)
}

pub fn get_password(account: AccountId) -> Result<Option<String>, Error> {
    match entry(account)?.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn delete_password(account: AccountId) -> Result<(), Error> {
    match entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}