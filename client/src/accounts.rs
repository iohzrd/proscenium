//! The accounts on this device. An account is an identity with its data, in a directory
//! of its own that the node opens; the app runs one account at a time and restarts to
//! switch to another.
//!
//! The first account's directory is the app's data directory itself, where an installation
//! from before there were accounts keeps its data; each further account has a directory
//! in `accounts` below it. The file `accounts.json` there lists the accounts, with the
//! name and public key each had when it last ran, and names the one the app opens.

use crate::translate::tr;
use gpui_kit::{App, Global};
use serde_json::{Value, json};
use std::io;
use std::path::PathBuf;

/// The id of the account whose directory is the app's data directory.
const MAIN: &str = "main";
/// The directory, in the app's data directory, of the other accounts' directories.
const ACCOUNTS_DIR: &str = "accounts";
/// The list of accounts, in the app's data directory.
const INDEX_FILE: &str = "accounts.json";

/// An account of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// `MAIN`, or the decimal number that names the account's directory.
    pub id: String,
    /// The profile's display name when the account last ran; `None` before it has one.
    pub name: Option<String>,
    /// The identity's public key when the account last ran.
    pub pubkey: Option<String>,
}

impl Account {
    fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            pubkey: None,
        }
    }

    /// What the account is called in the list: its name, or a stand-in before it has one.
    pub fn label(&self) -> String {
        match self.name.as_deref() {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => tr!("New account").to_string(),
        }
    }
}

/// The accounts on this device and which of them the app runs, available to every view
/// as a GPUI global.
#[derive(Debug, Clone)]
pub struct Accounts {
    root: PathBuf,
    accounts: Vec<Account>,
    active: String,
}

impl Global for Accounts {}

/// Whether `id` names an account: `MAIN` or a decimal number, so that an id read from the
/// index never names a path outside the accounts' directory.
fn is_valid_id(id: &str) -> bool {
    id == MAIN || (!id.is_empty() && id.len() <= 9 && id.bytes().all(|b| b.is_ascii_digit()))
}

impl Accounts {
    /// The accounts of the app's data directory `root`. Without a readable index there is
    /// the first account alone, as in an installation from before there were accounts,
    /// and with it every account whose directory exists.
    pub fn load(root: PathBuf) -> Self {
        let index = std::fs::read(root.join(INDEX_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let mut accounts: Vec<Account> = Vec::new();
        let mut active = None;
        match &index {
            Some(index) => {
                for entry in index["accounts"].as_array().into_iter().flatten() {
                    let Some(id) = entry["id"].as_str().filter(|id| is_valid_id(id)) else {
                        continue;
                    };
                    if accounts.iter().any(|a| a.id == id) {
                        continue;
                    }
                    let text = |key: &str| entry[key].as_str().map(str::to_string);
                    accounts.push(Account {
                        id: id.to_string(),
                        name: text("name"),
                        pubkey: text("pubkey"),
                    });
                }
                active = index["active"].as_str().map(str::to_string);
            }
            None => {
                accounts.push(Account::new(MAIN));
                let mut found: Vec<u32> = std::fs::read_dir(root.join(ACCOUNTS_DIR))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                    .filter(|name| is_valid_id(name))
                    .filter_map(|name| name.parse().ok())
                    .collect();
                found.sort_unstable();
                accounts.extend(found.into_iter().map(|n| Account::new(n.to_string())));
            }
        }
        if accounts.is_empty() {
            accounts.push(Account::new(MAIN));
        }
        let active = active
            .filter(|active| accounts.iter().any(|a| a.id == *active))
            .unwrap_or_else(|| accounts[0].id.clone());
        Self {
            root,
            accounts,
            active,
        }
    }

    /// The accounts, in the order they were added.
    pub fn list(&self) -> &[Account] {
        &self.accounts
    }

    /// The id of the account the app runs, or opens when it starts next.
    pub fn active(&self) -> &str {
        &self.active
    }

    fn dir(&self, id: &str) -> PathBuf {
        if id == MAIN {
            self.root.clone()
        } else {
            self.root.join(ACCOUNTS_DIR).join(id)
        }
    }

    /// The data directory of the active account, which the node opens.
    pub fn active_dir(&self) -> PathBuf {
        self.dir(&self.active)
    }

    /// Write the index, by renaming a complete file into its place.
    fn save(&self) -> io::Result<()> {
        let accounts: Vec<Value> = self
            .accounts
            .iter()
            .map(|a| json!({ "id": a.id, "name": a.name, "pubkey": a.pubkey }))
            .collect();
        let index = json!({ "active": self.active, "accounts": accounts });
        std::fs::create_dir_all(&self.root)?;
        let partial = self.root.join(format!("{INDEX_FILE}.partial"));
        std::fs::write(&partial, serde_json::to_vec_pretty(&index)?)?;
        std::fs::rename(partial, self.root.join(INDEX_FILE))
    }

    /// Add an account with an empty directory and make it the one the app opens next;
    /// the node creates its identity there. Returns its id.
    pub fn add(&mut self) -> io::Result<String> {
        let taken = |n: u32| {
            let id = n.to_string();
            self.accounts.iter().any(|a| a.id == id) || self.dir(&id).exists()
        };
        let id = (2u32..)
            .find(|n| !taken(*n))
            .map(|n| n.to_string())
            .ok_or_else(|| io::Error::other("no free account number"))?;
        std::fs::create_dir_all(self.dir(&id))?;
        let before = (self.accounts.clone(), self.active.clone());
        self.accounts.push(Account::new(id.clone()));
        self.active = id.clone();
        if let Err(e) = self.save() {
            (self.accounts, self.active) = before;
            return Err(e);
        }
        Ok(id)
    }

    /// Make the account `id` the one the app opens next.
    pub fn switch(&mut self, id: &str) -> io::Result<()> {
        if !self.accounts.iter().any(|a| a.id == id) {
            return Err(io::Error::other("no such account"));
        }
        let before = std::mem::replace(&mut self.active, id.to_string());
        self.save().inspect_err(|_| self.active = before)
    }

    /// Record the name and the public key of the active account, for the list that is
    /// shown while another account runs. Writes only when one of them changed.
    pub fn describe(&mut self, name: Option<&str>, pubkey: &str) {
        let Some(account) = self.accounts.iter_mut().find(|a| a.id == self.active) else {
            return;
        };
        let name = name.filter(|name| !name.is_empty()).map(str::to_string);
        if account.name == name && account.pubkey.as_deref() == Some(pubkey) {
            return;
        }
        account.name = name;
        account.pubkey = Some(pubkey.to_string());
        if let Err(e) = self.save() {
            log::warn!("writing the list of accounts: {e}");
        }
    }

    /// Take the account `id` off the list and return the paths that hold its data, for
    /// `delete_data`. The active account is not removed: the app has its data open.
    pub fn remove(&mut self, id: &str) -> io::Result<Vec<PathBuf>> {
        if id == self.active {
            return Err(io::Error::other("the account in use cannot be removed"));
        }
        let Some(position) = self.accounts.iter().position(|a| a.id == id) else {
            return Err(io::Error::other("no such account"));
        };
        let paths = if id == MAIN {
            // The first account's directory holds the other accounts too.
            std::fs::read_dir(&self.root)?
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name().is_some_and(|name| {
                        name != ACCOUNTS_DIR
                            && name != INDEX_FILE
                            && name.to_str() != Some(&format!("{INDEX_FILE}.partial"))
                    })
                })
                .collect()
        } else {
            vec![self.dir(id)]
        };
        let removed = self.accounts.remove(position);
        if let Err(e) = self.save() {
            self.accounts.insert(position, removed);
            return Err(e);
        }
        Ok(paths)
    }
}

/// Delete the files and directories at `paths`, the data of a removed account
/// (`Accounts::remove`). Every path is tried; the first failure is returned.
pub fn delete_data(paths: &[PathBuf]) -> io::Result<()> {
    let mut result = Ok(());
    for path in paths {
        let deleted = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        match deleted {
            Err(e) if e.kind() != io::ErrorKind::NotFound && result.is_ok() => result = Err(e),
            _ => {}
        }
    }
    result
}

/// Record `name` as the active account's name, with its public key
/// (`Accounts::describe`), if `pubkey` is the user's own and the app has a list of
/// accounts.
pub fn describe_active(pubkey: &protocol::Pubkey, name: &str, cx: &mut App) {
    if !cx.has_global::<Accounts>() || pubkey != crate::bridge::Node::global(cx).pubkey() {
        return;
    }
    cx.global_mut::<Accounts>()
        .describe(Some(name), &pubkey.to_string());
}

/// Make the account `id` the one in use: the app restarts and opens it.
pub fn switch_to(id: &str, cx: &mut App) -> io::Result<()> {
    cx.global_mut::<Accounts>().switch(id)?;
    cx.restart();
    Ok(())
}

/// Add an account and open it: the app restarts on a new identity, at the welcome page.
pub fn add_and_open(cx: &mut App) -> io::Result<()> {
    cx.global_mut::<Accounts>().add()?;
    cx.restart();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(accounts: &Accounts) -> Vec<&str> {
        accounts.list().iter().map(|a| a.id.as_str()).collect()
    }

    #[test]
    fn accounts_are_added_switched_between_and_removed() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let root = dir.path().join("data");

        // An installation without an index has the first account, in the root itself.
        let mut accounts = Accounts::load(root.clone());
        assert_eq!(ids(&accounts), [MAIN]);
        assert_eq!(accounts.active_dir(), root);
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        std::fs::write(root.join("social.db"), b"main").unwrap();
        accounts.describe(Some("Tess"), "aa11");

        // A new account gets a directory of its own and is opened next.
        let second = accounts.add().unwrap();
        assert_eq!(second, "2");
        let second_dir = root.join(ACCOUNTS_DIR).join("2");
        assert!(second_dir.is_dir());
        let mut accounts = Accounts::load(root.clone());
        assert_eq!(ids(&accounts), [MAIN, "2"]);
        assert_eq!(accounts.active(), "2");
        assert_eq!(accounts.active_dir(), second_dir);
        assert_eq!(accounts.list()[0].label(), "Tess");
        assert_eq!(accounts.list()[0].pubkey.as_deref(), Some("aa11"));
        assert_eq!(accounts.list()[1].label(), "New account");
        std::fs::write(second_dir.join("social.db"), b"second").unwrap();

        // The account in use is not removed; another one is, with its data.
        assert!(accounts.remove("2").is_err());
        assert!(accounts.switch("7").is_err());
        accounts.switch(MAIN).unwrap();
        assert_eq!(Accounts::load(root.clone()).active_dir(), root);
        let third = accounts.add().unwrap();
        assert_eq!(third, "3");
        let paths = accounts.remove("2").unwrap();
        assert_eq!(paths, std::slice::from_ref(&second_dir));
        delete_data(&paths).unwrap();
        assert!(!second_dir.exists());
        assert_eq!(ids(&Accounts::load(root.clone())), [MAIN, "3"]);

        // Removing the first account deletes its data and keeps the other accounts.
        let third_dir = root.join(ACCOUNTS_DIR).join("3");
        std::fs::write(third_dir.join("social.db"), b"third").unwrap();
        let mut paths = accounts.remove(MAIN).unwrap();
        paths.sort();
        assert_eq!(paths, [root.join("blobs"), root.join("social.db")]);
        delete_data(&paths).unwrap();
        assert!(!root.join("social.db").exists());
        assert!(third_dir.join("social.db").exists());
        let accounts = Accounts::load(root.clone());
        assert_eq!(ids(&accounts), ["3"]);
        assert_eq!(accounts.active_dir(), third_dir);
    }

    #[test]
    fn a_damaged_index_is_replaced_by_the_directories_found() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join(ACCOUNTS_DIR).join("4")).unwrap();
        std::fs::create_dir_all(root.join(ACCOUNTS_DIR).join("notes")).unwrap();
        std::fs::write(root.join(INDEX_FILE), b"{ not json").unwrap();
        let accounts = Accounts::load(root.clone());
        assert_eq!(ids(&accounts), [MAIN, "4"]);
        assert_eq!(accounts.active(), MAIN);

        // Ids that would name a path elsewhere, and an active id not in the list, are
        // not taken from an index.
        let index = json!({
            "active": "../elsewhere",
            "accounts": [{ "id": "../elsewhere" }, { "id": "4", "name": "Cy" }, { "id": "4" }],
        });
        std::fs::write(root.join(INDEX_FILE), index.to_string()).unwrap();
        let accounts = Accounts::load(root.clone());
        assert_eq!(ids(&accounts), ["4"]);
        assert_eq!(accounts.active(), "4");
        assert_eq!(accounts.list()[0].label(), "Cy");
    }
}
