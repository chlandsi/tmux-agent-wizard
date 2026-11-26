//! The standalone app's last two visited sessions. Merely moving the cursor is not a visit.

use super::{Feed, actions, machine};
use crate::machine::{split_id, words};
use crate::tui::{Lending, app::App, machines::namespaced};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Destination {
    pub machine: Option<String>,
    pub session: String,
}

impl Destination {
    fn id(&self) -> String {
        match self.machine.as_deref() {
            Some(machine) => namespaced(machine, &self.session),
            None => self.session.clone(),
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq, Clone)]
pub(super) struct History {
    current: Option<Destination>,
    previous: Option<Destination>,
}

impl History {
    /// Called only for a confirmed visit, never for a requested or failed attach.
    pub(super) fn visited(&mut self, destination: Destination) {
        if self.current.as_ref() == Some(&destination) {
            return;
        }
        if self.previous.as_ref() == Some(&destination) {
            std::mem::swap(&mut self.current, &mut self.previous);
        } else {
            self.previous = self.current.replace(destination);
        }
    }
}

impl Feed<'_> {
    pub(super) fn toggle_previous_session(
        &mut self,
        app: &mut App,
        screen: &mut impl Lending,
    ) -> anyhow::Result<()> {
        let Some(destination) = self.navigation.previous.clone() else {
            app.toast("no previous session");
            return Ok(());
        };
        let id = destination.id();
        let pane = app
            .snap
            .spaces
            .iter()
            .find(|space| space.session_id == id)
            .and_then(|space| space.active_pane_id.clone());
        match destination.machine {
            Some(name) => {
                // Use the ordinary live-connection refusal before judging the cached session list.
                if self.machine_to_enter(&name).is_ok()
                    && self.state_lacks(&name, &destination.session)
                {
                    self.refused(app, words::gone(&id));
                    return Ok(());
                }
                let raw_pane = pane.as_deref().map(|pane| split_id(pane).1);
                self.go_by_route(
                    app,
                    screen,
                    machine::Route::Attach {
                        machine: name,
                        target: destination.session,
                        pane: raw_pane.map(str::to_string),
                    },
                )?;
            }
            None => {
                self.go_in(
                    app,
                    screen,
                    actions::Landing {
                        target: destination.session,
                        pane,
                        note: None,
                    },
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Unlent, feed_over, paths_in};
    use super::*;
    use crate::cli::test_support::{Stub, calls, sessions_tmux, stub_tmux};
    use crate::config::Config;
    use crate::tui::{data::Snapshot, theme};

    fn destination(machine: &str, session: &str) -> Destination {
        Destination {
            machine: (!machine.is_empty()).then(|| machine.to_string()),
            session: session.into(),
        }
    }

    #[test]
    fn visits_and_toggles_keep_exactly_two_machine_qualified_sessions() {
        let a = destination("a", "$1");
        let b = destination("b", "$1");
        let c = destination("b", "$2");
        let d = destination("", "$1");
        let mut history = History::default();
        assert_eq!(history.previous, None);
        for at in [&a, &b, &c] {
            history.visited(at.clone());
        }
        for at in [&b, &c, &b] {
            let previous = history.current.clone();
            history.visited(at.clone());
            assert_eq!(history.current.as_ref(), Some(at));
            assert_eq!(history.previous, previous);
        }
        history.visited(d.clone());
        assert_eq!(history.previous, Some(b.clone()));
        for at in [&b, &d, &b, &d] {
            history.visited(at.clone());
            assert_eq!(history.current.as_ref(), Some(at));
        }
        let before = history.clone();
        history.visited(d);
        assert_eq!(
            history, before,
            "the current destination is not another visit"
        );
    }

    #[test]
    fn local_attaches_toggle_sessions_not_panes_and_do_not_record_attach_through() {
        let dir = tempfile::tempdir().unwrap();
        let (tmux, log) = sessions_tmux(dir.path(), &[("$3", "$3"), ("$4", "$4"), ("$5", "$5")]);
        let paths = paths_in(dir.path());
        let cfg = Config::default();
        let theme = theme::resolve(&cfg.theme.name, &cfg.theme.custom).theme;
        let mut app = App::new(&cfg, theme, String::new(), Snapshot::default());
        app.enter_app_mode(None, None);
        let mut feed = feed_over(&tmux, &cfg, &paths);
        let enter = |feed: &mut Feed, app: &mut App, session: &str| {
            feed.go_in(
                app,
                &mut Unlent,
                actions::Landing {
                    target: session.into(),
                    pane: None,
                    note: None,
                },
            )
            .unwrap();
        };
        for session in ["$3", "$4", "$5", "$5"] {
            enter(&mut feed, &mut app, session);
        }
        assert_eq!(feed.navigation.current, Some(destination("", "$5")));
        assert_eq!(feed.navigation.previous, Some(destination("", "$4")));
        for session in ["$4", "$5", "$4"] {
            feed.perform(
                std::path::Path::new("/nonexistent/taw"),
                &mut app,
                &mut Unlent,
                &actions::Action::TogglePreviousSession,
            )
            .unwrap();
            assert_eq!(feed.navigation.current, Some(destination("", session)));
        }
        enter(&mut feed, &mut app, "$3");
        assert_eq!(feed.navigation.previous, Some(destination("", "$4")));
        feed.toggle_previous_session(&mut app, &mut Unlent).unwrap();
        assert_eq!(feed.navigation.current, Some(destination("", "$4")));
        assert_eq!(feed.navigation.previous, Some(destination("", "$3")));
        assert!(
            !calls(&log)
                .iter()
                .flatten()
                .any(|arg| arg == "last-session")
        );
    }

    #[test]
    fn no_previous_or_a_deleted_local_session_does_not_change_history_or_attach() {
        let dir = tempfile::tempdir().unwrap();
        let (tmux, log) = stub_tmux(
            dir.path(),
            &Stub {
                session_gone: true,
                ..Stub::default()
            },
        );
        let paths = paths_in(dir.path());
        let cfg = Config::default();
        let theme = theme::resolve(&cfg.theme.name, &cfg.theme.custom).theme;
        let mut app = App::new(&cfg, theme, String::new(), Snapshot::default());
        let mut feed = feed_over(&tmux, &cfg, &paths);
        for session in [None, Some("$3"), Some("$4")] {
            if let Some(session) = session {
                feed.navigation.visited(destination("", session));
            }
            let before = feed.navigation.clone();
            feed.toggle_previous_session(&mut app, &mut Unlent).unwrap();
            assert_eq!(feed.navigation, before);
            assert_eq!(
                app.live_toast(),
                Some(if session == Some("$4") {
                    "that session is gone"
                } else {
                    "no previous session"
                })
            );
        }
        assert!(!calls(&log).iter().any(|call| call[0] == "attach-session"));
    }
}
