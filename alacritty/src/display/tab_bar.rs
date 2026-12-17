//! Layout of the tab bar shown above the terminal.
//!
//! It is only visible with multiple tabs, unless it is also the window's title bar.

use std::cmp;
use std::ops::Range;

use unicode_width::UnicodeWidthChar;

use crate::config::window::TabCloseButton;
use crate::display::SHORTENER;
use crate::string::{ShortenDirection, StrShortener};

/// Minimum width of a tab in columns required to show its close button.
const MIN_CLOSE_BUTTON_WIDTH: usize = 10;

/// Width of the buttons in columns, including one column of padding on each side.
const BUTTON_WIDTH: usize = 3;

/// Label of the button for closing a tab.
pub const CLOSE_BUTTON_LABEL: char = '×';

/// Label of the button for creating a new tab.
const NEW_TAB_BUTTON_LABEL: char = '+';

/// Element of the tab bar.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TabBarElement {
    Tab(usize),
    CloseButton(usize),
    NewTabButton,
}

impl TabBarElement {
    /// Index of the tab this element belongs to.
    fn tab_index(self) -> Option<usize> {
        match self {
            Self::Tab(index) | Self::CloseButton(index) => Some(index),
            Self::NewTabButton => None,
        }
    }
}

/// Visible section of the tab bar, which is either a tab or the new tab button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// Columns occupied by the segment.
    pub columns: Range<usize>,
    /// First column of the label.
    pub label_column: usize,
    pub label: String,
    /// Column of the close button's label, if the button is visible.
    pub close_button: Option<usize>,
    pub is_active: bool,
    pub is_hovered: bool,
}

/// Tabs of a window.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct TabBar {
    titles: Vec<String>,
    active: usize,
    close_button: TabCloseButton,
    hovered: Option<TabBarElement>,
    is_title_bar: bool,
}

impl TabBar {
    pub fn new(titles: Vec<String>, active: usize, close_button: TabCloseButton) -> Self {
        Self { titles, active, close_button, hovered: None, is_title_bar: false }
    }

    /// Set whether the tab bar is the window's title bar, which makes it always visible.
    #[inline]
    pub fn set_title_bar(&mut self, is_title_bar: bool) {
        self.is_title_bar = is_title_bar;
    }

    /// Whether there is only a single tab, which is used as the window's title.
    #[inline]
    pub fn has_single_tab(&self) -> bool {
        self.titles.len() == 1
    }

    /// Whether the tab bar should be shown.
    #[inline]
    pub fn is_visible(&self) -> bool {
        self.is_title_bar || self.titles.len() > 1
    }

    /// Element below the mouse cursor.
    #[inline]
    pub fn hovered(&self) -> Option<TabBarElement> {
        self.hovered
    }

    /// Update the element below the mouse cursor.
    #[inline]
    pub fn set_hovered(&mut self, hovered: Option<TabBarElement>) {
        self.hovered = hovered;
    }

    /// Whether the mouse cursor is above a tab, which makes its close button visible.
    #[inline]
    pub fn is_tab_hovered(&self, index: usize) -> bool {
        self.hovered.and_then(TabBarElement::tab_index) == Some(index)
    }

    /// Get the element at the specified column.
    ///
    /// Close buttons are returned even if they're hidden because their tab isn't hovered.
    pub fn element_at(&self, column: usize, columns: usize) -> Option<TabBarElement> {
        if Self::new_tab_button(self.titles.len(), columns).is_some_and(|r| r.contains(&column)) {
            return Some(TabBarElement::NewTabButton);
        }

        let (index, tab) =
            self.tabs(columns).enumerate().find(|(_, range)| range.contains(&column))?;
        if self.close_button_columns(&tab).is_some_and(|range| range.contains(&column)) {
            Some(TabBarElement::CloseButton(index))
        } else {
            Some(TabBarElement::Tab(index))
        }
    }

    /// Visible segments of the tab bar, from left to right.
    ///
    /// The title of a single tab is centered inside of `window_columns`, which includes the space
    /// after the tab bar's own `columns`.
    pub fn segments(&self, columns: usize, window_columns: usize) -> Vec<Segment> {
        let mut segments: Vec<_> = self
            .tabs(columns)
            .zip(&self.titles)
            .enumerate()
            .map(|(index, (tab, title))| self.tab_segment(index, tab, title, window_columns))
            .collect();

        if let Some(columns) = Self::new_tab_button(self.titles.len(), columns) {
            segments.push(Segment {
                label_column: columns.start + BUTTON_WIDTH / 2,
                label: NEW_TAB_BUTTON_LABEL.into(),
                close_button: None,
                is_active: false,
                is_hovered: self.hovered == Some(TabBarElement::NewTabButton),
                columns,
            });
        }

        segments
    }

    /// Columns of each visible tab.
    ///
    /// All columns which aren't used by the new tab button are evenly distributed between the tabs.
    fn tabs(&self, columns: usize) -> impl Iterator<Item = Range<usize>> {
        let count = self.titles.len();
        let available = match Self::new_tab_button(count, columns) {
            Some(button) => button.start,
            None => cmp::max(columns, count),
        };

        (0..count)
            .map(move |i| i * available / count..(i + 1) * available / count)
            .take_while(move |tab| tab.end <= columns)
    }

    /// Columns of the new tab button, if there is enough space for it.
    fn new_tab_button(tab_count: usize, columns: usize) -> Option<Range<usize>> {
        let start = columns.checked_sub(BUTTON_WIDTH)?;
        (start >= tab_count).then_some(start..columns)
    }

    /// Columns of a tab's close button, if there is enough space for it.
    fn close_button_columns(&self, tab: &Range<usize>) -> Option<Range<usize>> {
        match self.close_button {
            // Closing the only tab is the same as closing the window.
            _ if self.has_single_tab() || tab.len() < MIN_CLOSE_BUTTON_WIDTH => None,
            TabCloseButton::Left => Some(tab.start..tab.start + BUTTON_WIDTH),
            TabCloseButton::Right => Some(tab.end - BUTTON_WIDTH..tab.end),
        }
    }

    /// Segment for a single tab, with its title centered.
    fn tab_segment(
        &self,
        index: usize,
        columns: Range<usize>,
        title: &str,
        window_columns: usize,
    ) -> Segment {
        let is_hovered = self.is_tab_hovered(index);
        let close_button = self.close_button_columns(&columns);

        // Use the same margin on both sides to keep the title centered, independent of whether the
        // close button is currently visible.
        let margin = match columns.len() {
            _ if close_button.is_some() => BUTTON_WIDTH,
            0..=2 => 0,
            _ => 1,
        };
        let max_width = columns.len() - 2 * margin;

        // Strip characters which do not occupy any cells, since they'd break the alignment.
        let title: String =
            title.chars().filter(|c| c.width().is_some_and(|width| width > 0)).collect();

        // The shortener emits a spacer for every fullwidth character, so each character of the
        // shortened text corresponds to one column.
        let label: String =
            StrShortener::new(&title, max_width, ShortenDirection::Right, Some(SHORTENER))
                .collect();
        let label_width = label.chars().count();
        let spare_width = max_width.saturating_sub(label_width);

        // Center a single tab's title inside the window, as far as the tab's width allows it.
        let label_offset = if self.has_single_tab() {
            let centered = window_columns.saturating_sub(label_width) / 2;
            centered.saturating_sub(margin).min(spare_width)
        } else {
            spare_width / 2
        };

        Segment {
            label_column: columns.start + margin + label_offset,
            label,
            close_button: close_button
                .filter(|_| is_hovered)
                .map(|button| button.start + BUTTON_WIDTH / 2),
            is_active: index == self.active,
            is_hovered,
            columns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab_bar(titles: &[&str]) -> TabBar {
        tab_bar_with_button(titles, TabCloseButton::Right)
    }

    fn tab_bar_with_button(titles: &[&str], close_button: TabCloseButton) -> TabBar {
        TabBar::new(titles.iter().map(|title| title.to_string()).collect(), 0, close_button)
    }

    #[test]
    fn visible_with_multiple_tabs() {
        assert!(!TabBar::default().is_visible());
        assert!(!tab_bar(&["a"]).is_visible());
        assert!(tab_bar(&["a", "b"]).is_visible());
    }

    #[test]
    fn title_bar_is_always_visible() {
        let mut tab_bar = tab_bar(&["a"]);
        tab_bar.set_title_bar(true);
        assert!(tab_bar.is_visible());
    }

    #[test]
    fn single_tab() {
        // The title is centered in the window, rather than the tab.
        let segments = tab_bar(&["ab"]).segments(33, 40);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].columns, 0..30);
        assert_eq!(segments[0].label_column, 19);

        // Long titles are moved to the left, to stay inside the tab.
        let title = "a".repeat(26);
        assert_eq!(tab_bar(&[&title]).segments(33, 40)[0].label_column, 3);

        // There is no close button.
        assert_eq!(tab_bar(&["ab"]).element_at(1, 33), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar(&["ab"]).element_at(29, 33), Some(TabBarElement::Tab(0)));
    }

    #[test]
    fn empty_tab_bar() {
        assert_eq!(TabBar::default().element_at(0, 20), None);
    }

    #[test]
    fn elements() {
        let tab_bar = tab_bar(&["a", "b"]);

        // Each tab is 10 columns wide.
        assert_eq!(tab_bar.element_at(0, 23), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.element_at(6, 23), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.element_at(7, 23), Some(TabBarElement::CloseButton(0)));
        assert_eq!(tab_bar.element_at(10, 23), Some(TabBarElement::Tab(1)));
        assert_eq!(tab_bar.element_at(19, 23), Some(TabBarElement::CloseButton(1)));
        assert_eq!(tab_bar.element_at(20, 23), Some(TabBarElement::NewTabButton));
        assert_eq!(tab_bar.element_at(22, 23), Some(TabBarElement::NewTabButton));
        assert_eq!(tab_bar.element_at(23, 23), None);
    }

    #[test]
    fn left_close_button() {
        let tab_bar = tab_bar_with_button(&["a", "b"], TabCloseButton::Left);

        // Each tab is 10 columns wide.
        assert_eq!(tab_bar.element_at(0, 23), Some(TabBarElement::CloseButton(0)));
        assert_eq!(tab_bar.element_at(2, 23), Some(TabBarElement::CloseButton(0)));
        assert_eq!(tab_bar.element_at(3, 23), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.element_at(10, 23), Some(TabBarElement::CloseButton(1)));
    }

    #[test]
    fn no_close_button_in_narrow_tabs() {
        let mut tab_bar = tab_bar(&["a", "b"]);
        tab_bar.set_hovered(Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.element_at(8, 21), Some(TabBarElement::Tab(0)));
        assert_eq!(tab_bar.segments(21, 21)[0].close_button, None);
    }

    #[test]
    fn segments_fill_all_columns() {
        for count in 2..12 {
            for columns in count + BUTTON_WIDTH..100 {
                let segments = tab_bar(&vec!["title"; count]).segments(columns, columns);
                assert_eq!(segments.len(), count + 1);

                let mut end = 0;
                for segment in &segments {
                    assert_eq!(segment.columns.start, end);
                    end = segment.columns.end;
                }
                assert_eq!(end, columns);

                // The width of tabs differs by at most one column.
                let widths = segments[..count].iter().map(|segment| segment.columns.len());
                assert!(widths.clone().max().unwrap() - widths.min().unwrap() <= 1);
            }
        }
    }

    #[test]
    fn close_button_only_visible_while_hovered() {
        let mut tab_bar = tab_bar(&["a", "b"]);
        assert!(tab_bar.segments(23, 23).iter().all(|segment| segment.close_button.is_none()));
        let label_column = tab_bar.segments(23, 23)[1].label_column;

        for element in [TabBarElement::Tab(1), TabBarElement::CloseButton(1)] {
            tab_bar.set_hovered(Some(element));
            let segments = tab_bar.segments(23, 23);
            assert_eq!(segments[0].close_button, None);
            assert_eq!(segments[1].close_button, Some(18));
            assert!(segments[1].is_hovered);

            // Hovering does not move the title.
            assert_eq!(segments[1].label_column, label_column);
        }
    }

    #[test]
    fn centered_labels() {
        let tab_bar = tab_bar(&["ab", "a very long title", "日本語のタイトル", "e\u{301}\t"]);
        let segments = tab_bar.segments(51, 51);

        // Each tab is 12 columns wide, with 6 columns for the label.
        let label = |i: usize| (segments[i].label_column, segments[i].label.as_str());
        assert_eq!(label(0), (5, "ab"));
        assert_eq!(label(1), (15, "a ver…"));
        assert_eq!(label(3), (41, "e"));
        assert_eq!(label(4), (49, "+"));

        // Fullwidth characters are followed by a spacer.
        assert!(segments[2].label.starts_with("日 本 "));
        assert!(segments[2].label.chars().count() <= 6);

        assert!(segments[0].is_active);
        assert!(!segments[1].is_active);
    }

    #[test]
    fn more_tabs_than_columns() {
        let tab_bar = tab_bar(&["a"; 10]);
        assert_eq!(tab_bar.segments(5, 5).len(), 5);
        assert_eq!(tab_bar.element_at(4, 5), Some(TabBarElement::Tab(4)));
        assert_eq!(tab_bar.element_at(5, 5), None);
    }
}
