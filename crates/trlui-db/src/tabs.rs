//! The query tabs of a connection: names, order and the active one.

use serde::{Deserialize, Serialize};
use trlui_core::ids::TabId;

const PREFIX: &str = "Tab ";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryTab {
    pub id: TabId,
    pub name: String,
    #[serde(default)]
    pub caret: usize,
    #[serde(default)]
    pub scroll_line: usize,
}

/// Never empty, and `active` is always one of `items`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Raw")]
pub struct QueryTabs {
    active: TabId,
    items: Vec<QueryTab>,
}

/// What the file says, before it is repaired.
#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    active: Option<TabId>,
    #[serde(default)]
    items: Vec<QueryTab>,
}

impl From<Raw> for QueryTabs {
    fn from(raw: Raw) -> Self {
        let Some(first) = raw.items.first() else {
            return Self::default();
        };
        let active = raw
            .active
            .filter(|active| raw.items.iter().any(|t| &t.id == active))
            .unwrap_or_else(|| first.id.clone());
        Self {
            active,
            items: raw.items,
        }
    }
}

impl Default for QueryTabs {
    fn default() -> Self {
        Self::single(TabId::new(), 0, 0)
    }
}

/// The number of a default name, such as 3 of `Tab 3`.
fn number(name: &str) -> Option<u32> {
    let digits = name.strip_prefix(PREFIX)?;
    digits.parse().ok().filter(|_| !digits.starts_with('+'))
}

impl QueryTabs {
    /// One tab, named `Tab 1`.
    pub fn single(id: TabId, caret: usize, scroll_line: usize) -> Self {
        let tab = QueryTab {
            id: id.clone(),
            name: format!("{PREFIX}1"),
            caret,
            scroll_line,
        };
        Self {
            active: id,
            items: vec![tab],
        }
    }

    pub fn items(&self) -> &[QueryTab] {
        &self.items
    }

    pub fn active(&self) -> &TabId {
        &self.active
    }

    pub fn get(&self, id: &TabId) -> Option<&QueryTab> {
        self.items.iter().find(|t| &t.id == id)
    }

    fn get_mut(&mut self, id: &TabId) -> Option<&mut QueryTab> {
        self.items.iter_mut().find(|t| &t.id == id)
    }

    /// A new tab at the end, which becomes active.
    pub fn add(&mut self) -> TabId {
        let highest = self.items.iter().filter_map(|t| number(&t.name)).max();
        let id = TabId::new();
        self.items.push(QueryTab {
            id: id.clone(),
            name: format!("{PREFIX}{}", u64::from(highest.unwrap_or(0)) + 1),
            caret: 0,
            scroll_line: 0,
        });
        self.active = id.clone();
        id
    }

    /// Whether another tab became active.
    pub fn activate(&mut self, id: &TabId) -> bool {
        if &self.active == id || self.get(id).is_none() {
            return false;
        }
        self.active = id.clone();
        true
    }

    /// Whether the name changed. A blank one keeps the old.
    pub fn rename(&mut self, id: &TabId, name: &str) -> bool {
        let name = name.trim();
        match self.get_mut(id) {
            Some(tab) if !name.is_empty() && tab.name != name => {
                tab.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    /// Closing the active tab activates the one to its right, else its left.
    /// Closing the last one leaves a new `Tab 1`.
    pub fn close(&mut self, id: &TabId) -> bool {
        let Some(at) = self.items.iter().position(|t| &t.id == id) else {
            return false;
        };
        self.items.remove(at);
        if self.items.is_empty() {
            *self = Self::default();
        } else if &self.active == id {
            let next = at.min(self.items.len() - 1);
            self.active = self.items[next].id.clone();
        }
        true
    }

    /// Whether the caret or the first visible line moved.
    pub fn set_position(&mut self, id: &TabId, caret: usize, scroll_line: usize) -> bool {
        match self.get_mut(id) {
            Some(tab) if (tab.caret, tab.scroll_line) != (caret, scroll_line) => {
                (tab.caret, tab.scroll_line) = (caret, scroll_line);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(tabs: &QueryTabs) -> Vec<&str> {
        tabs.items().iter().map(|t| t.name.as_str()).collect()
    }

    fn id(tabs: &QueryTabs, index: usize) -> TabId {
        tabs.items()[index].id.clone()
    }

    #[test]
    fn new_tabs_take_the_next_number() {
        let mut tabs = QueryTabs::default();
        assert_eq!(names(&tabs), ["Tab 1"]);
        tabs.add();
        let third = tabs.add();
        assert_eq!(names(&tabs), ["Tab 1", "Tab 2", "Tab 3"]);
        assert_eq!(tabs.active(), &third);
        assert!(tabs.close(&id(&tabs, 1)));
        tabs.add();
        assert_eq!(names(&tabs), ["Tab 1", "Tab 3", "Tab 4"]);
        assert!(tabs.rename(&id(&tabs, 2), "orders"));
        tabs.add();
        assert_eq!(names(&tabs), ["Tab 1", "Tab 3", "orders", "Tab 4"]);
    }

    #[test]
    fn odd_names_do_not_break_numbering() {
        let mut tabs = QueryTabs::default();
        for _ in 0..3 {
            tabs.add();
        }
        for (i, name) in ["Tab 99999999999999999999", "tab 7", "Tab 07x", "Tab 4294967295"]
            .iter()
            .enumerate()
        {
            assert!(tabs.rename(&id(&tabs, i), name));
        }
        tabs.add();
        assert_eq!(tabs.items()[4].name, "Tab 4294967296");
    }

    #[test]
    fn closing_moves_to_a_neighbour() {
        let mut tabs = QueryTabs::default();
        tabs.add();
        tabs.add();
        let (a, b, c) = (id(&tabs, 0), id(&tabs, 1), id(&tabs, 2));
        assert!(tabs.activate(&b));
        assert!(tabs.close(&b));
        assert_eq!(tabs.active(), &c);
        assert!(tabs.close(&c));
        assert_eq!(tabs.active(), &a);
        let d = tabs.add();
        assert!(tabs.activate(&a));
        assert!(tabs.close(&d));
        assert_eq!(tabs.active(), &a);
    }

    #[test]
    fn closing_the_last_tab_leaves_a_new_one() {
        let mut tabs = QueryTabs::default();
        let only = id(&tabs, 0);
        assert!(tabs.close(&only));
        assert_eq!(names(&tabs), ["Tab 1"]);
        assert_ne!(tabs.active(), &only);
        assert_eq!(tabs.active(), &id(&tabs, 0));
    }

    #[test]
    fn rename_trims_and_refuses_blank() {
        let mut tabs = QueryTabs::default();
        let only = id(&tabs, 0);
        assert!(tabs.rename(&only, "  orders "));
        assert!(!tabs.rename(&only, "   "));
        assert!(!tabs.rename(&only, "orders"));
        assert_eq!(names(&tabs), ["orders"]);
    }

    #[test]
    fn unknown_ids_change_nothing() {
        let mut tabs = QueryTabs::default();
        let before = tabs.clone();
        let other = TabId::new();
        assert!(!tabs.activate(&other));
        assert!(!tabs.rename(&other, "x"));
        assert!(!tabs.close(&other));
        assert!(!tabs.set_position(&other, 1, 1));
        assert_eq!(tabs, before);
    }

    #[test]
    fn positions_change_only_when_they_move() {
        let mut tabs = QueryTabs::default();
        let only = id(&tabs, 0);
        assert!(tabs.set_position(&only, 4, 2));
        assert!(!tabs.set_position(&only, 4, 2));
        let tab = tabs.get(&only).unwrap();
        assert_eq!((tab.caret, tab.scroll_line), (4, 2));
    }

    #[test]
    fn a_damaged_list_is_repaired() {
        let a = TabId::new();
        let json = format!(
            r#"{{"active":"{}","items":[{{"id":"{a}","name":"a"}}]}}"#,
            TabId::new()
        );
        let tabs: QueryTabs = serde_json::from_str(&json).unwrap();
        assert_eq!(tabs.active(), &a);

        let json = format!(r#"{{"active":"{a}","items":[]}}"#);
        let tabs: QueryTabs = serde_json::from_str(&json).unwrap();
        assert_eq!(names(&tabs), ["Tab 1"]);
        assert_eq!(tabs.active(), &tabs.items()[0].id);
    }
}
