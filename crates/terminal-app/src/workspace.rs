// SPDX-License-Identifier: AGPL-3.0-only
//! Workspace tabs and the chart settings each one holds, changed only
//! through [`Workspaces::apply`].

/// Longest workspace name, in characters.
pub const MAX_NAME_CHARS: usize = 40;

/// Most open workspaces (the `Alt+1…9` shortcuts reach all of them).
pub const MAX_TABS: usize = 9;

/// Most closed workspaces kept for reopening.
const MAX_CLOSED: usize = 10;

/// How bars are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartStyle {
    /// Observed OHLC candles.
    #[default]
    Candles,
    /// Heikin-Ashi smoothed candles.
    HeikinAshi,
}

impl ChartStyle {
    /// Returns the stable value used in the style picker.
    pub const fn id(self) -> &'static str {
        match self {
            ChartStyle::Candles => "candles",
            ChartStyle::HeikinAshi => "heikin-ashi",
        }
    }

    /// Returns the display title.
    pub const fn title(self) -> &'static str {
        match self {
            ChartStyle::Candles => "Candles",
            ChartStyle::HeikinAshi => "Heikin Ashi",
        }
    }

    /// Returns the style whose picker value is `id`.
    pub fn from_id(id: &str) -> Option<ChartStyle> {
        [ChartStyle::Candles, ChartStyle::HeikinAshi]
            .into_iter()
            .find(|style| style.id() == id)
    }
}

/// An indicator added to a chart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StudyRef {
    /// Identity within the workspace, stable while the study is shown.
    pub key: u32,
    /// Registry ID in `joseph-indicators`.
    pub id: String,
}

/// What one workspace's chart shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartSettings {
    /// Canonical instrument ID, such as `binance:spot:BTCUSDT`.
    pub instrument_id: String,
    /// Contract timeframe token.
    pub timeframe: String,
    /// Bar style.
    pub style: ChartStyle,
    /// Indicators in the order they were added.
    pub studies: Vec<StudyRef>,
}

impl Default for ChartSettings {
    /// Returns an hourly candle chart of Binance spot BTCUSDT without studies.
    fn default() -> Self {
        ChartSettings {
            instrument_id: "binance:spot:BTCUSDT".into(),
            timeframe: "1h".into(),
            style: ChartStyle::Candles,
            studies: Vec::new(),
        }
    }
}

/// One workspace tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    /// Stable identity.
    pub id: u32,
    /// Display name.
    pub name: String,
    /// The chart.
    pub chart: ChartSettings,
}

/// A change to the workspaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceAction {
    /// Opens a new workspace after the active one, with its chart settings.
    New,
    /// Opens a copy of the active workspace after it.
    Duplicate,
    /// Closes the active workspace and activates its right neighbour (the
    /// last workspace stays open).
    CloseActive,
    /// Closes the workspace with this ID.
    Close(u32),
    /// Reopens the most recently closed workspace where it was.
    Reopen,
    /// Activates the next workspace, wrapping around.
    Next,
    /// Activates the previous workspace, wrapping around.
    Previous,
    /// Activates the workspace at this 1-based position, if any.
    SelectNumber(u8),
    /// Activates the workspace with this ID.
    Activate(u32),
    /// Renames a workspace; blank names are refused.
    Rename(u32, String),
    /// Moves the workspace at one position to another.
    Move {
        /// Current position.
        from: usize,
        /// New position.
        to: usize,
    },
    /// Shows another instrument on the active chart.
    SetInstrument(String),
    /// Changes the active chart's timeframe token.
    SetTimeframe(String),
    /// Changes the active chart's bar style.
    SetStyle(ChartStyle),
    /// Adds the indicator with this registry ID to the active chart.
    AddStudy(String),
    /// Removes the indicator with this key from the active chart.
    RemoveStudy(u32),
}

/// The open workspaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspaces {
    /// Tabs in display order; never empty.
    tabs: Vec<Workspace>,
    /// Index of the active tab.
    active: usize,
    /// Closed tabs with their former position, most recent last.
    closed: Vec<(usize, Workspace)>,
    /// Next workspace ID.
    next_id: u32,
    /// Next study key.
    next_key: u32,
}

impl Default for Workspaces {
    /// Returns one workspace with the default chart.
    fn default() -> Self {
        Workspaces::new(ChartSettings::default())
    }
}

impl Workspaces {
    /// Returns a single workspace named "Workspace 1" showing `chart`.
    pub fn new(chart: ChartSettings) -> Workspaces {
        Workspaces {
            tabs: vec![Workspace {
                id: 1,
                name: "Workspace 1".into(),
                chart,
            }],
            active: 0,
            closed: Vec::new(),
            next_id: 2,
            next_key: 1,
        }
    }

    /// Returns the tabs in display order.
    pub fn tabs(&self) -> &[Workspace] {
        &self.tabs
    }

    /// Returns the active tab's index.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// Returns the active workspace.
    pub fn active(&self) -> &Workspace {
        &self.tabs[self.active]
    }

    /// Returns whether a closed workspace can be reopened.
    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    /// Returns a new workspace ID.
    fn fresh_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Returns the first unused "Workspace n" name.
    fn fresh_name(&self) -> String {
        (1..)
            .map(|n| format!("Workspace {n}"))
            .find(|name| self.tabs.iter().all(|tab| &tab.name != name))
            .unwrap_or_default()
    }

    /// Inserts `workspace` after the active tab and activates it; refused
    /// when [`MAX_TABS`] are open.
    fn open(&mut self, workspace: Workspace) -> bool {
        if self.tabs.len() >= MAX_TABS {
            return false;
        }
        self.active += 1;
        self.tabs.insert(self.active, workspace);
        true
    }

    /// Closes the tab at `index`, keeping it for [`WorkspaceAction::Reopen`].
    fn close_at(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        let tab = self.tabs.remove(index);
        self.closed.push((index, tab));
        if self.closed.len() > MAX_CLOSED {
            self.closed.remove(0);
        }
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        true
    }

    /// Applies `action` and returns whether anything changed.
    pub fn apply(&mut self, action: WorkspaceAction) -> bool {
        let count = self.tabs.len();
        match action {
            WorkspaceAction::New => {
                let workspace = Workspace {
                    id: self.fresh_id(),
                    name: self.fresh_name(),
                    chart: ChartSettings {
                        studies: Vec::new(),
                        ..self.active().chart.clone()
                    },
                };
                self.open(workspace)
            }
            WorkspaceAction::Duplicate => {
                let mut workspace = self.active().clone();
                workspace.id = self.fresh_id();
                workspace.name = format!("{} copy", workspace.name)
                    .chars()
                    .take(MAX_NAME_CHARS)
                    .collect();
                self.open(workspace)
            }
            WorkspaceAction::CloseActive => self.close_at(self.active),
            WorkspaceAction::Close(id) => match self.tabs.iter().position(|tab| tab.id == id) {
                Some(index) => self.close_at(index),
                None => false,
            },
            WorkspaceAction::Reopen => {
                if self.tabs.len() >= MAX_TABS {
                    return false;
                }
                let Some((index, tab)) = self.closed.pop() else {
                    return false;
                };
                let index = index.min(self.tabs.len());
                self.tabs.insert(index, tab);
                self.active = index;
                true
            }
            WorkspaceAction::Next => {
                let next = (self.active + 1) % count;
                std::mem::replace(&mut self.active, next) != next
            }
            WorkspaceAction::Previous => {
                let previous = (self.active + count - 1) % count;
                std::mem::replace(&mut self.active, previous) != previous
            }
            WorkspaceAction::SelectNumber(number) => {
                let index = usize::from(number).wrapping_sub(1);
                if index >= count || index == self.active {
                    return false;
                }
                self.active = index;
                true
            }
            WorkspaceAction::Activate(id) => match self.tabs.iter().position(|tab| tab.id == id) {
                Some(index) if index != self.active => {
                    self.active = index;
                    true
                }
                _ => false,
            },
            WorkspaceAction::Rename(id, name) => {
                let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
                match self.tabs.iter_mut().find(|tab| tab.id == id) {
                    Some(tab) if !name.is_empty() && tab.name != name => {
                        tab.name = name;
                        true
                    }
                    _ => false,
                }
            }
            WorkspaceAction::Move { from, to } => {
                if from >= count || to >= count || from == to {
                    return false;
                }
                let active_id = self.active().id;
                let tab = self.tabs.remove(from);
                self.tabs.insert(to, tab);
                self.active = self
                    .tabs
                    .iter()
                    .position(|tab| tab.id == active_id)
                    .unwrap_or(0);
                true
            }
            WorkspaceAction::SetInstrument(instrument_id) => {
                let chart = &mut self.tabs[self.active].chart;
                std::mem::replace(&mut chart.instrument_id, instrument_id.clone()) != instrument_id
            }
            WorkspaceAction::SetTimeframe(token) => {
                let chart = &mut self.tabs[self.active].chart;
                std::mem::replace(&mut chart.timeframe, token.clone()) != token
            }
            WorkspaceAction::SetStyle(style) => {
                let chart = &mut self.tabs[self.active].chart;
                std::mem::replace(&mut chart.style, style) != style
            }
            WorkspaceAction::AddStudy(id) => {
                let key = self.next_key;
                self.next_key += 1;
                self.tabs[self.active]
                    .chart
                    .studies
                    .push(StudyRef { key, id });
                true
            }
            WorkspaceAction::RemoveStudy(key) => {
                let studies = &mut self.tabs[self.active].chart.studies;
                let before = studies.len();
                studies.retain(|study| study.key != key);
                studies.len() != before
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the tab names in order.
    fn names(workspaces: &Workspaces) -> Vec<&str> {
        workspaces
            .tabs()
            .iter()
            .map(|tab| tab.name.as_str())
            .collect()
    }

    /// New tabs open after the active one with fresh names and no studies.
    #[test]
    fn new_tabs_follow_the_active_one() {
        let mut ws = Workspaces::default();
        assert!(ws.apply(WorkspaceAction::AddStudy("ema".into())));
        assert!(ws.apply(WorkspaceAction::SetTimeframe("5m".into())));
        assert!(ws.apply(WorkspaceAction::New));
        assert_eq!(names(&ws), ["Workspace 1", "Workspace 2"]);
        assert_eq!(ws.active_index(), 1);
        assert_eq!(ws.active().chart.timeframe, "5m");
        assert!(ws.active().chart.studies.is_empty());
        assert!(ws.apply(WorkspaceAction::Duplicate));
        assert_eq!(
            names(&ws),
            ["Workspace 1", "Workspace 2", "Workspace 2 copy"]
        );
        for _ in 0..10 {
            ws.apply(WorkspaceAction::New);
        }
        assert_eq!(ws.tabs().len(), MAX_TABS);
        assert!(!ws.apply(WorkspaceAction::New));
    }

    /// Closing keeps one tab and reopening restores the position.
    #[test]
    fn close_and_reopen() {
        let mut ws = Workspaces::default();
        assert!(!ws.apply(WorkspaceAction::CloseActive));
        ws.apply(WorkspaceAction::New);
        ws.apply(WorkspaceAction::New);
        ws.apply(WorkspaceAction::SelectNumber(2));
        let closed = ws.active().id;
        assert!(ws.apply(WorkspaceAction::CloseActive));
        assert_eq!(names(&ws), ["Workspace 1", "Workspace 3"]);
        assert_eq!(ws.active().name, "Workspace 3");
        assert!(ws.can_reopen());
        assert!(ws.apply(WorkspaceAction::Reopen));
        assert_eq!(ws.active().id, closed);
        assert_eq!(ws.active_index(), 1);
        assert!(!ws.apply(WorkspaceAction::Reopen));
        ws.apply(WorkspaceAction::SelectNumber(3));
        assert!(ws.apply(WorkspaceAction::Close(1)));
        assert_eq!(ws.active_index(), 1);
        assert_eq!(ws.active().name, "Workspace 3");
    }

    /// Next, previous and numbers wrap or ignore missing tabs.
    #[test]
    fn switching() {
        let mut ws = Workspaces::default();
        assert!(!ws.apply(WorkspaceAction::Next));
        ws.apply(WorkspaceAction::New);
        ws.apply(WorkspaceAction::New);
        assert!(ws.apply(WorkspaceAction::Next));
        assert_eq!(ws.active_index(), 0);
        assert!(ws.apply(WorkspaceAction::Previous));
        assert_eq!(ws.active_index(), 2);
        assert!(!ws.apply(WorkspaceAction::SelectNumber(9)));
        assert!(!ws.apply(WorkspaceAction::SelectNumber(0)));
        let first = ws.tabs()[0].id;
        assert!(ws.apply(WorkspaceAction::Activate(first)));
        assert!(!ws.apply(WorkspaceAction::Activate(first)));
    }

    /// Renaming trims and bounds names; moving keeps the active tab.
    #[test]
    fn rename_and_move() {
        let mut ws = Workspaces::default();
        ws.apply(WorkspaceAction::New);
        let id = ws.active().id;
        assert!(!ws.apply(WorkspaceAction::Rename(id, "   ".into())));
        assert!(ws.apply(WorkspaceAction::Rename(
            id,
            format!("  {}  ", "x".repeat(60))
        )));
        assert_eq!(ws.active().name.len(), MAX_NAME_CHARS);
        assert!(ws.apply(WorkspaceAction::Move { from: 1, to: 0 }));
        assert_eq!(ws.active_index(), 0);
        assert_eq!(ws.active().id, id);
        assert!(!ws.apply(WorkspaceAction::Move { from: 0, to: 5 }));
    }

    /// Chart settings change only on the active workspace.
    #[test]
    fn chart_settings() {
        let mut ws = Workspaces::default();
        ws.apply(WorkspaceAction::New);
        assert!(ws.apply(WorkspaceAction::SetStyle(ChartStyle::HeikinAshi)));
        assert!(!ws.apply(WorkspaceAction::SetStyle(ChartStyle::HeikinAshi)));
        assert!(ws.apply(WorkspaceAction::SetInstrument(
            "binance:perp:ETHUSDT".into()
        )));
        ws.apply(WorkspaceAction::AddStudy("rsi".into()));
        ws.apply(WorkspaceAction::AddStudy("rsi".into()));
        let keys: Vec<u32> = ws.active().chart.studies.iter().map(|s| s.key).collect();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
        assert!(ws.apply(WorkspaceAction::RemoveStudy(keys[0])));
        assert!(!ws.apply(WorkspaceAction::RemoveStudy(keys[0])));
        assert_eq!(ws.tabs()[0].chart, ChartSettings::default());
        assert_eq!(
            ChartStyle::from_id("heikin-ashi"),
            Some(ChartStyle::HeikinAshi)
        );
    }
}
