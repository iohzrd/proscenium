//! The Accounts section of the Preferences page: the accounts of this device
//! (`crate::accounts`), switching between them, adding and removing one.

use super::PreferencesView;
use crate::accounts::{self, Account, Accounts};
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, IntoElement, ParentElement, PromptLevel, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};

impl PreferencesView {
    /// Open another account, or a new one when `id` is `None`: the app restarts.
    fn open_account(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        let opened = match id {
            Some(id) => accounts::switch_to(id, cx),
            None => accounts::add_and_open(cx),
        };
        self.account_error = opened
            .err()
            .map(|e| tr!("The account could not be opened: {error}", error = e));
        cx.notify();
    }

    /// Remove `account`, which is not the one in use, once the user confirms: it leaves
    /// the list and its data is deleted from this device.
    fn remove_account(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        if self.removing_account {
            return;
        }
        let (remove, cancel) = (tr!("Remove account"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Remove the account {name}?", name = account.label()),
            Some(&tr!(
                "Its identity keys and everything it stores on this device are deleted. Without its recovery phrase or another device linked to it, the identity cannot be used again."
            )),
            &[remove.as_ref(), cancel.as_ref()],
            cx,
        );
        let id = account.id.clone();
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let Ok(removed) = this.update(cx, |this, cx| {
                let removed = cx.global_mut::<Accounts>().remove(&id);
                this.removing_account = removed.is_ok();
                cx.notify();
                removed
            }) else {
                return;
            };
            let deleted = match removed {
                Ok(paths) => {
                    cx.background_spawn(async move { accounts::delete_data(&paths) })
                        .await
                }
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                this.removing_account = false;
                this.account_error = deleted
                    .err()
                    .map(|e| tr!("The account could not be removed: {error}", error = e));
                cx.notify();
            });
        })
        .detach();
    }

    /// The accounts on this device, where the app keeps a list of them.
    pub(super) fn accounts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let accounts = cx.try_global::<Accounts>()?.clone();
        let theme = cx.theme();
        let (muted, danger, mono) = (
            theme.muted_foreground,
            theme.danger,
            theme.mono_font_family.clone(),
        );
        let rows: Vec<AnyElement> = accounts
            .list()
            .iter()
            .map(|account| {
                let id = account.id.clone();
                let in_use = id == accounts.active();
                let key = account.pubkey.as_deref().map(protocol::short_id);
                h_flex()
                    .id(SharedString::from(format!("account-{id}")))
                    .test_support()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .items_center()
                    .child(div().child(account.label()))
                    .children(key.map(|key| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .font_family(mono.clone())
                            .child(key)
                    }))
                    .child(div().flex_1())
                    .when(in_use, |row| {
                        row.child(div().text_xs().text_color(muted).child(tr!("In use")))
                    })
                    .when(!in_use, |row| {
                        let (switch_to, removed) = (id.clone(), account.clone());
                        row.child(
                            Button::new(SharedString::from(format!("account-switch-{id}")))
                                .label(tr!("Switch"))
                                .small()
                                .outline()
                                .disabled(self.removing_account)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_account(Some(&switch_to), cx)
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("account-remove-{id}")))
                                .label(tr!("Remove"))
                                .small()
                                .ghost()
                                .disabled(self.removing_account)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.remove_account(&removed, window, cx)
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        Some(
            Self::section(&tr!("Accounts"), cx)
                .child(div().text_sm().text_color(muted).child(tr!(
                    "Each account is an identity of its own with its own data on this device. One account runs at a time: switching restarts the app, and the other accounts receive nothing until they are opened again."
                )))
                .children(rows)
                .when_some(self.account_error.clone(), |section, error| {
                    section.child(
                        div()
                            .id("account-error")
                            .test_support()
                            .text_sm()
                            .text_color(danger)
                            .child(error),
                    )
                })
                .child(
                    Button::new("account-add")
                        .label(tr!("Add account"))
                        .small()
                        .outline()
                        .disabled(self.removing_account)
                        .on_click(cx.listener(|this, _, _, cx| this.open_account(None, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use std::rc::Rc;

    #[gpui_kit::test]
    fn accounts_are_added_switched_to_and_removed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let dir = tempfile::tempdir().expect("temporary directory");
        let root = dir.path().to_path_buf();
        // The first account is in use, and a second one exists.
        let mut accounts = Accounts::load(root.clone());
        let second = accounts.add().expect("a second account");
        accounts.switch("main").expect("the first account");
        let second_dir = Accounts::load(root.clone()).active_dir().join("accounts/2");
        std::fs::write(second_dir.join("social.db"), b"data").expect("write");
        cx.update(|cx| cx.set_global(accounts));
        let restarts = Rc::new(std::cell::Cell::new(0));
        let _restart = cx.update(|cx| {
            let restarts = restarts.clone();
            cx.on_app_restart(move |_| restarts.set(restarts.get() + 1))
        });
        let stored = |root: &std::path::Path| Accounts::load(root.to_path_buf());
        let (window, _) = open(cx, node.take_events());
        click(window, "nav-preferences", cx);

        // The account in use shows the profile's name, and cannot be switched to or
        // removed.
        wait_until(cx, |cx| {
            cx.read(|cx| cx.global::<Accounts>().list()[0].label() == "Tess")
        });
        reveal(window, "preferences-page", "account-add", cx);
        assert!(shows(window, "account-main", cx));
        assert!(!shows(window, "account-switch-main", cx));
        assert!(!shows(window, "account-remove-main", cx));
        assert_eq!(stored(&root).list()[0].label(), "Tess");

        // Switching names the other account as the one to open and restarts the app.
        click(window, &format!("account-switch-{second}"), cx);
        assert_eq!(restarts.get(), 1);
        assert_eq!(stored(&root).active(), second);
        assert_eq!(stored(&root).active_dir(), second_dir);
        cx.update(|cx| cx.global_mut::<Accounts>().switch("main"))
            .expect("the first account");
        cx.run_until_parked();

        // Removing asks first, then deletes the account's data.
        click(window, &format!("account-remove-{second}"), cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(second_dir.exists());
        click(window, &format!("account-remove-{second}"), cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Remove account");
        wait_until(cx, |_| !second_dir.exists());
        wait_until(cx, |cx| !shows(window, &format!("account-{second}"), cx));
        assert_eq!(stored(&root).list().len(), 1);
        assert!(!shows(window, "account-error", cx));

        // A new account is opened at once.
        click(window, "account-add", cx);
        assert_eq!(restarts.get(), 2);
        let accounts = stored(&root);
        assert_eq!(accounts.list().len(), 2);
        assert_ne!(accounts.active(), "main");
        assert!(accounts.active_dir().is_dir());
    }
}
