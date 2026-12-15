//! Layout of the tab bar shown above the terminal when a window has multiple tabs.

use std::cmp;

use unicode_width::UnicodeWidthChar;

use crate::display::SHORTENER;
use crate::string::{ShortenDirection, StrShortener};

/// Maximum width of a single tab in columns.
const MAX_TAB_WIDTH: usize = 30;

/// Minimum width of a tab in columns required to show its close button.
const MIN_CLOSE_BUTTON_WIDTH: usize = 10;

/// Button for closing a tab, placed at the tab's end.
const CLOSE_BUTTON: &str = "× ";

/// Button for creating a new tab, placed after the last tab.
const NEW_TAB_BUTTON: &str = " + ";

/// Element of the tab bar.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TabBarElement {
    Tab(usize),
    CloseButton(usize),
    NewTabButton,
}

/// Tabs of a window.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct TabBar {
    titles: Vec<String>,
    active: usize,
}

impl TabBar {
    pub fn new(titles: Vec<String>, active: usize) -> Self {
        Self { titles, active }
    }

    /// Whether the tab bar should be shown.
    #[inline]
    pub fn is_visible(&self) -> bool {
        self.titles.len() > 1
    }

    /// Index of the active tab.
    #[inline]
    pub fn active(&self) -> usize {
        self.active
    }

    /// Get the element at the specified column.
    pub fn element_at(&self, column: usize, columns: usize) -> Option<TabBarElement> {
        let tab_width = self.tab_width(columns);
        let tabs_end = tab_width * self.titles.len();

        if column >= columns {
            None
        } else if column < tabs_end {
            let index = column / tab_width;
            let remaining = tab_width - column % tab_width;
            if tab_width >= MIN_CLOSE_BUTTON_WIDTH && remaining <= CLOSE_BUTTON.chars().count() {
                Some(TabBarElement::CloseButton(index))
            } else {
                Some(TabBarElement::Tab(index))
            }
        } else if column < tabs_end + NEW_TAB_BUTTON.len() {
            Some(TabBarElement::NewTabButton)
        } else {
            None
        }
    }

    /// Text segments of the tab bar, with their starting column and tab index.
    ///
    /// The new tab button doesn't have a tab index.
    pub fn segments(&self, columns: usize) -> Vec<(usize, Option<usize>, String)> {
        let tab_width = self.tab_width(columns);

        let mut segments: Vec<_> = self
            .titles
            .iter()
            .enumerate()
            .map(|(i, title)| (i * tab_width, Some(i), Self::tab_text(i, title, tab_width)))
            .take_while(|(start, ..)| start + tab_width <= columns)
            .collect();

        let tabs_end = tab_width * self.titles.len();
        if tabs_end + NEW_TAB_BUTTON.len() <= columns {
            segments.push((tabs_end, None, NEW_TAB_BUTTON.into()));
        }

        segments
    }

    /// Width of each tab in columns.
    fn tab_width(&self, columns: usize) -> usize {
        let available = columns.saturating_sub(NEW_TAB_BUTTON.len());
        (available / cmp::max(self.titles.len(), 1)).clamp(1, MAX_TAB_WIDTH)
    }

    /// Text for a single tab, always filling the entire `width`.
    fn tab_text(index: usize, title: &str, width: usize) -> String {
        let button = if width >= MIN_CLOSE_BUTTON_WIDTH { CLOSE_BUTTON } else { "" };
        let label_width = width - button.chars().count();

        // Strip characters which do not occupy any cells, since they'd break the alignment.
        let title = title.chars().filter(|c| c.width().is_some_and(|width| width > 0));
        let label: String = format!(" {}: ", index + 1).chars().chain(title).collect();

        // Keep one column between the label and whatever follows it.
        //
        // The shortener emits a spacer for every fullwidth character, so each character of the
        // shortened text corresponds to one column.
        let max_width = cmp::max(label_width.saturating_sub(1), 1);
        let label: String =
            StrShortener::new(&label, max_width, ShortenDirection::Right, Some(SHORTENER))
                .collect();

        format!("{label:<label_width$}{button}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab_bar(titles: &[&str]) -> TabBar {
        TabBar::new(titles.iter().map(|title| title.to_string()).collect(), 0)
    }

    #[test]
    fn visible_with_multiple_tabs() {
        assert!(!TabBar::default().is_visible());
        assert!(!tab_bar(&["a"]).is_visible());
        assert!(tab_bar(&["a", "b"]).is_visible());
    }

    #[test]
    fn elements() {
        let tab_bar = tab_bar(&["a", "b"]);

        // Each tab is 10 columns wide.
        assert_eq!(tab_bar.element_at(0, 23), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.element_at(7, 23), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.element_at(8, 23), Some(TabBarElement::CloseButton(0)));
        assert_eq!(tab_bar.element_at(10, 23), Some(TabBarElement::Tab(1)));
        assert_eq!(tab_bar.element_at(19, 23), Some(TabBarElement::CloseButton(1)));
        assert_eq!(tab_bar.element_at(20, 23), Some(TabBarElement::NewTabButton));
        assert_eq!(tab_bar.element_at(23, 23), None);

        // Tabs do not grow past their maximum width.
        assert_eq!(tab_bar.element_at(59, 100), Some(TabBarElement::CloseButton(1)));
        assert_eq!(tab_bar.element_at(62, 100), Some(TabBarElement::NewTabButton));
        assert_eq!(tab_bar.element_at(63, 100), None);
    }

    #[test]
    fn no_close_button_in_narrow_tabs() {
        let tab_bar = tab_bar(&["a", "b"]);
        assert_eq!(tab_bar.element_at(8, 21), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.segments(21)[0].2, " 1: a    ");
    }

    #[test]
    fn segments_fill_tab_width() {
        let tab_bar = tab_bar(&["a", "a very long title", "日本語のタイトル", "e\u{301}\t"]);
        let segments = tab_bar.segments(51);

        assert_eq!(segments[0], (0, Some(0), " 1: a     × ".into()));
        assert_eq!(segments[1], (12, Some(1), " 2: a ve… × ".into()));
        assert_eq!(segments[3], (36, Some(3), " 4: e     × ".into()));
        assert_eq!(segments[4], (48, None, " + ".into()));
        for (_, _, text) in &segments[..4] {
            assert_eq!(text.chars().count(), 12);
        }
    }

    #[test]
    fn more_tabs_than_columns() {
        let tab_bar = tab_bar(&["a"; 10]);
        assert_eq!(tab_bar.segments(5).len(), 5);
        assert_eq!(tab_bar.element_at(4, 5), Some(TabBarElement::Tab(4)));
        assert_eq!(tab_bar.element_at(5, 5), None);
    }
}
