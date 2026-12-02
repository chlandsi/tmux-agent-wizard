//! Status rail: `#{@agent_wizard_status}`, the opt-in status-line token
//! summarizes connected machines while an app holds a fresh lease, otherwise this
//! server's panes. `@agent_wizard_local_status` always describes just this server.

use crate::config::{Config, StatusIndicators};
use crate::machine::files;
use crate::paths::Paths;
use crate::store::AgentState;
use crate::tmux::{PaneInfo, Tmux};
use crate::tui::data::Snapshot;
use serde::{Deserialize, Serialize};

/// Agent counts for a whole server or a connected-machine snapshot, never just one session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counts {
    pub blocked: usize,
    pub error: usize,
    pub working: usize,
    pub done: usize,
    pub idle: usize,
    pub unknown: usize,
}

/// Tallies `panes` by `agent.state`; panes with no agent (`state: None`) are not
/// counted anywhere.
pub fn counts(panes: &[PaneInfo]) -> Counts {
    count_states(panes.iter().map(|pane| pane.agent.state))
}

pub(crate) fn snapshot_counts(snap: &Snapshot) -> Counts {
    count_states(
        snap.agents
            .iter()
            .filter(|agent| !snap.greyed(agent.machine))
            .map(|agent| agent.state),
    )
}

pub(crate) fn count_states(states: impl IntoIterator<Item = Option<AgentState>>) -> Counts {
    let mut c = Counts::default();
    for state in states {
        match state {
            Some(AgentState::Blocked) => c.blocked += 1,
            Some(AgentState::Error) => c.error += 1,
            Some(AgentState::Working) => c.working += 1,
            Some(AgentState::Done) => c.done += 1,
            Some(AgentState::Idle) => c.idle += 1,
            Some(AgentState::Unknown) => c.unknown += 1,
            None => {}
        }
    }
    c
}

/// One rendered rail entry: the glyph and colour for a state, in the fixed
/// blocked, error, working, done, idle, unknown order.
struct Entry {
    count: usize,
    colour: &'static str,
    dot: &'static str,
    symbol: &'static str,
}

const ENTRIES: [(&str, &str, &str); 6] = [
    // (colour, dot glyph, symbol glyph), one row per state, in rail order.
    ("yellow", "\u{25cf}", "\u{23f8}"),      // blocked: ● / ⏸
    ("red", "\u{25cf}", "\u{2717}"),         // error:   ● / ✗
    ("blue", "\u{25cf}", "\u{23f5}"),        // working: ● / ⏵
    ("green", "\u{25cf}", "\u{2713}"),       // done:    ● / ✓
    ("brightblack", "\u{25cf}", "\u{25cb}"), // idle:    ● / ○
    ("magenta", "\u{25cf}", "?"),            // unknown: ● / ?
];

/// Renders `c` as the rail text: one `#[fg=<colour>]<glyph><n>` per non-zero state,
/// space-separated, in blocked, error, working, done, idle, unknown order, ending in
/// `#[default]`. `"dots"` uses `●` for every state; `"symbols"` uses a distinct glyph
/// per state (`⏸ ✗ ⏵ ✓ ○ ?`). `""` when every count is zero.
pub fn render(c: &Counts, style: StatusIndicators) -> String {
    let counts = [c.blocked, c.error, c.working, c.done, c.idle, c.unknown];
    let entries: Vec<Entry> = counts
        .into_iter()
        .zip(ENTRIES)
        .map(|(count, (colour, dot, symbol))| Entry {
            count,
            colour,
            dot,
            symbol,
        })
        .collect();

    let parts: Vec<String> = entries
        .iter()
        .filter(|e| e.count > 0)
        .map(|e| {
            let glyph = match style {
                StatusIndicators::Dots => e.dot,
                StatusIndicators::Symbols => e.symbol,
            };
            format!("#[fg={}]{glyph}{}", e.colour, e.count)
        })
        .collect();

    if parts.is_empty() {
        return String::new();
    }
    format!("{}#[default]", parts.join(" "))
}

/// Recomputes the rail from a fresh `list_panes` and writes it to
/// `@agent_wizard_status` (the global option users add to their own status line).
/// Called by the watcher after every transition and by `taw status refresh`. Returns
/// the text that was written.
pub fn refresh(t: &Tmux, cfg: &Config, paths: &Paths) -> anyhow::Result<String> {
    let panes = t.list_panes()?;
    publish(t, cfg, paths, counts(&panes))
}

/// Publishes the app's live summary when its lease and counts are fresh; otherwise this server's.
fn publish(t: &Tmux, cfg: &Config, paths: &Paths, local: Counts) -> anyhow::Result<String> {
    let app = files::app_status(paths, files::now_ms());
    publish_counts(t, cfg, local, app)
}

fn publish_counts(
    t: &Tmux,
    cfg: &Config,
    local: Counts,
    app: Option<Counts>,
) -> anyhow::Result<String> {
    let effective = app.unwrap_or(local);
    let text = render(&effective, cfg.ui.status_indicators);
    let local_text = render(&local, cfg.ui.status_indicators);
    let blocked = effective.blocked.to_string();
    t.run_ok(&[
        "set-option",
        "-g",
        "@agent_wizard_status",
        &text,
        ";",
        "set-option",
        "-g",
        "@agent_wizard_local_status",
        &local_text,
        ";",
        "set-option",
        "-g",
        "@agent_wizard_blocked",
        &blocked,
        ";",
        "set-option",
        "-g",
        "@agent_wizard_status_scope",
        if app.is_some() { "app" } else { "local" },
    ])?;
    Ok(text)
}

#[derive(Default)]
pub(crate) struct Publisher {
    last: Option<(Counts, Option<Counts>)>,
}

impl Publisher {
    pub fn update(&mut self, t: &Tmux, cfg: &Config, paths: &Paths, local: Counts) {
        let app = files::app_status(paths, files::now_ms());
        if self.last == Some((local, app)) {
            return;
        }
        match publish_counts(t, cfg, local, app) {
            Ok(_) => self.last = Some((local, app)),
            Err(err) if crate::tmux::no_server(&err) => {}
            Err(err) => log::warn!("could not publish the agent status summary: {err:#}"),
        }
    }

    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// Restore the surviving lease holder's summary, or the local one, after an app/feed ends.
pub(crate) struct Restore<'a>(pub &'a Tmux, pub &'a Config, pub &'a Paths);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if let Err(err) = refresh(self.0, self.1, self.2)
            && !crate::tmux::no_server(&err)
        {
            log::warn!("could not restore the agent status summary: {err:#}");
        }
    }
}

/// Test fixtures shared with other modules' tests (the status line's bar counts the same
/// panes the rail does), so both build one realistic [`PaneInfo`].
#[cfg(test)]
pub(crate) mod tests_support {
    use crate::store::{AgentRecord, AgentState};
    use crate::tmux::PaneInfo;

    /// A pane in session `$1`, with an agent in `state` — or no agent at all for `None`,
    /// a plain shell — and every other field a plausible value.
    pub(crate) fn pane_with_state(state: Option<AgentState>) -> PaneInfo {
        PaneInfo {
            pane_id: "%1".to_string(),
            session_id: "$1".to_string(),
            session_name: "s".to_string(),
            session_path: "/tmp".to_string(),
            session_attached: 0,
            window_id: "@1".to_string(),
            window_index: 0,
            window_name: "w".to_string(),
            window_active: false,
            window_layout: String::new(),
            pane_index: 0,
            pane_active: false,
            pane_pid: 0,
            pane_current_command: String::new(),
            pane_current_path: String::new(),
            pane_title: String::new(),
            pane_width: 80,
            pane_height: 24,
            pane_dead: false,
            alternate_on: false,
            agent: AgentRecord {
                state,
                ..Default::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::pane_with_state;
    use super::*;

    #[test]
    fn snapshot_counts_include_local_and_connected_agents_but_not_offline_rows() {
        use crate::tui::data::{AgentRow, MachineHeader};
        let snap = Snapshot {
            machines: vec![
                MachineHeader {
                    live: true,
                    ..Default::default()
                },
                MachineHeader {
                    live: false,
                    ..Default::default()
                },
            ],
            agents: vec![
                AgentRow {
                    state: Some(AgentState::Working),
                    ..Default::default()
                },
                AgentRow {
                    state: Some(AgentState::Blocked),
                    machine: Some(0),
                    ..Default::default()
                },
                AgentRow {
                    state: Some(AgentState::Error),
                    machine: Some(1),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            snapshot_counts(&snap),
            Counts {
                working: 1,
                blocked: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn counts_tallies_panes_by_state_and_ignores_agent_less_panes() {
        let panes = [
            pane_with_state(Some(AgentState::Blocked)),
            pane_with_state(Some(AgentState::Working)),
            pane_with_state(Some(AgentState::Working)),
            pane_with_state(Some(AgentState::Working)),
            pane_with_state(Some(AgentState::Done)),
            pane_with_state(Some(AgentState::Done)),
            pane_with_state(None),
        ];
        let c = counts(&panes);
        assert_eq!(
            c,
            Counts {
                blocked: 1,
                error: 0,
                working: 3,
                done: 2,
                idle: 0,
                unknown: 0,
            }
        );
    }

    #[test]
    fn counts_of_no_panes_is_all_zero() {
        assert_eq!(counts(&[]), Counts::default());
    }

    #[test]
    fn render_is_empty_when_all_counts_are_zero() {
        assert_eq!(render(&Counts::default(), StatusIndicators::Dots), "");
        assert_eq!(render(&Counts::default(), StatusIndicators::Symbols), "");
    }

    #[test]
    fn render_dots_style_uses_a_coloured_dot_per_state() {
        let c = Counts {
            blocked: 1,
            error: 0,
            working: 3,
            done: 0,
            idle: 0,
            unknown: 0,
        };
        assert_eq!(
            render(&c, StatusIndicators::Dots),
            "#[fg=yellow]\u{25cf}1 #[fg=blue]\u{25cf}3#[default]"
        );
    }

    #[test]
    fn render_symbols_style_uses_a_distinct_glyph_per_state() {
        let c = Counts {
            blocked: 1,
            error: 0,
            working: 3,
            done: 2,
            idle: 0,
            unknown: 0,
        };
        assert_eq!(
            render(&c, StatusIndicators::Symbols),
            "#[fg=yellow]\u{23f8}1 #[fg=blue]\u{23f5}3 #[fg=green]\u{2713}2#[default]"
        );
    }

    #[test]
    fn render_orders_blocked_working_done_idle_unknown_and_omits_zero_counts() {
        // Only idle, unknown and blocked are non-zero; the field declaration order
        // (blocked, working, done, idle, unknown) is *not* blocked/idle/unknown, so
        // this proves render follows the documented rail order, not struct order.
        let c = Counts {
            blocked: 1,
            error: 0,
            working: 0,
            done: 0,
            idle: 3,
            unknown: 2,
        };
        assert_eq!(
            render(&c, StatusIndicators::Symbols),
            "#[fg=yellow]\u{23f8}1 #[fg=brightblack]\u{25cb}3 #[fg=magenta]?2#[default]"
        );
    }

    #[test]
    fn render_symbols_glyphs_match_the_spec_table() {
        let one_of_each = Counts {
            blocked: 1,
            error: 0,
            working: 1,
            done: 1,
            idle: 1,
            unknown: 1,
        };
        let text = render(&one_of_each, StatusIndicators::Symbols);
        assert!(text.contains("\u{23f8}1"), "blocked glyph ⏸: {text}");
        assert!(text.contains("\u{23f5}1"), "working glyph ⏵: {text}");
        assert!(text.contains('\u{2713}'), "done glyph ✓: {text}");
        assert!(text.contains('\u{25cb}'), "idle glyph ○: {text}");
        assert!(text.contains('?'), "unknown glyph ?: {text}");
    }

    #[test]
    fn an_agent_with_an_error_is_counted_and_drawn_second_in_red() {
        let panes = [
            pane_with_state(Some(AgentState::Done)),
            pane_with_state(Some(AgentState::Error)),
            pane_with_state(Some(AgentState::Blocked)),
            pane_with_state(Some(AgentState::Working)),
        ];
        let c = counts(&panes);
        assert_eq!((c.blocked, c.error, c.working, c.done), (1, 1, 1, 1));
        assert_eq!(
            render(&c, StatusIndicators::Symbols),
            "#[fg=yellow]\u{23f8}1 #[fg=red]\u{2717}1 #[fg=blue]\u{23f5}1 #[fg=green]\u{2713}1#[default]"
        );
        assert_eq!(
            render(&c, StatusIndicators::Dots),
            "#[fg=yellow]\u{25cf}1 #[fg=red]\u{25cf}1 #[fg=blue]\u{25cf}1 #[fg=green]\u{25cf}1#[default]"
        );
    }
}
