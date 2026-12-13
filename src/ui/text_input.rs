use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Font, FontWeight, Pixels, ShapedLine, SharedString, TextAlign, TextRun,
    canvas, div, point, prelude::*, px, quad, size,
};

use crate::ui::theme::{self, c, ca};

/// Full-featured single-line text editing state with UTF-8 safe cursor and selection range.
#[derive(Debug, Clone)]
pub struct TextEditState {
    pub text: String,
    /// UTF-8 byte index of the caret.
    pub cursor: usize,
    /// UTF-8 byte index of selection anchor (equals `cursor` when no text is selected).
    pub anchor: usize,
}

impl TextEditState {
    pub fn new(initial: String, select_all: bool) -> Self {
        let len = initial.len();
        Self {
            text: initial,
            cursor: len,
            anchor: if select_all { 0 } else { len },
        }
    }

    pub fn selected_range(&self) -> Range<usize> {
        let a = self.clamp_boundary(self.anchor);
        let b = self.clamp_boundary(self.cursor);
        if a <= b { a..b } else { b..a }
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected_range()]
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn move_to(&mut self, byte_idx: usize, extend: bool) {
        let idx = self.clamp_boundary(byte_idx);
        self.cursor = idx;
        if !extend {
            self.anchor = idx;
        }
    }

    pub fn select_word_at(&mut self, byte_idx: usize) {
        let idx = self.clamp_boundary(byte_idx);
        if self.text.is_empty() {
            self.anchor = 0;
            self.cursor = 0;
            return;
        }
        let is_word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '.' || ch == '-';
        let target_is_word = self.text[idx..]
            .chars()
            .next()
            .or_else(|| self.text[..idx].chars().next_back())
            .map(is_word)
            .unwrap_or(true);

        let mut start = idx;
        for (i, ch) in self.text[..idx].char_indices().rev() {
            if is_word(ch) == target_is_word {
                start = i;
            } else {
                break;
            }
        }
        let mut end = idx;
        for (off, ch) in self.text[idx..].char_indices() {
            if is_word(ch) == target_is_word {
                end = idx + off + ch.len_utf8();
            } else {
                break;
            }
        }
        self.anchor = start;
        self.cursor = end;
    }

    pub fn insert_str(&mut self, s: &str) {
        let range = self.selected_range();
        self.text.replace_range(range.clone(), s);
        let new_pos = range.start + s.len();
        self.cursor = new_pos;
        self.anchor = new_pos;
    }

    pub fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let range = self.selected_range();
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = range.start;
        true
    }

    pub fn backspace(&mut self, word: bool) {
        if self.delete_selection() {
            return;
        }
        let target = if word {
            self.prev_word_boundary(self.cursor)
        } else {
            self.prev_char_boundary(self.cursor)
        };
        if target < self.cursor {
            self.text.replace_range(target..self.cursor, "");
            self.cursor = target;
            self.anchor = target;
        }
    }

    pub fn delete_forward(&mut self, word: bool) {
        if self.delete_selection() {
            return;
        }
        let target = if word {
            self.next_word_boundary(self.cursor)
        } else {
            self.next_char_boundary(self.cursor)
        };
        if target > self.cursor {
            self.text.replace_range(self.cursor..target, "");
        }
    }

    pub fn move_left(&mut self, extend: bool, word: bool) {
        if !extend && self.has_selection() {
            let start = self.selected_range().start;
            self.cursor = start;
            self.anchor = start;
            return;
        }
        let next = if word {
            self.prev_word_boundary(self.cursor)
        } else {
            self.prev_char_boundary(self.cursor)
        };
        self.move_to(next, extend);
    }

    pub fn move_right(&mut self, extend: bool, word: bool) {
        if !extend && self.has_selection() {
            let end = self.selected_range().end;
            self.cursor = end;
            self.anchor = end;
            return;
        }
        let next = if word {
            self.next_word_boundary(self.cursor)
        } else {
            self.next_char_boundary(self.cursor)
        };
        self.move_to(next, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let len = self.text.len();
        self.move_to(len, extend);
    }

    fn clamp_boundary(&self, idx: usize) -> usize {
        let mut i = idx.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        let idx = self.clamp_boundary(idx);
        self.text[..idx]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        let idx = self.clamp_boundary(idx);
        self.text[idx..]
            .chars()
            .next()
            .map(|ch| idx + ch.len_utf8())
            .unwrap_or(self.text.len())
    }

    fn prev_word_boundary(&self, idx: usize) -> usize {
        let idx = self.clamp_boundary(idx);
        let mut iter = self.text[..idx].char_indices().rev().peekable();
        while let Some(&(_, ch)) = iter.peek() {
            if ch.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        let mut pos = 0;
        for (i, ch) in iter {
            if ch.is_whitespace() {
                return i + ch.len_utf8();
            }
            pos = i;
        }
        pos
    }

    fn next_word_boundary(&self, idx: usize) -> usize {
        let idx = self.clamp_boundary(idx);
        let mut iter = self.text[idx..].char_indices().peekable();
        while let Some(&(_, ch)) = iter.peek() {
            if !ch.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        for (off, ch) in iter {
            if !ch.is_whitespace() {
                return idx + off;
            }
        }
        self.text.len()
    }
}

/// Cached geometry of the currently active inline text input for exact mouse hit-testing & drag selection.
pub struct ActiveTextLayout {
    pub bounds: Bounds<Pixels>,
    pub shaped: ShapedLine,
    pub draw_offset_x: Pixels,
}

impl ActiveTextLayout {
    pub fn index_for_mouse_x(&self, mouse_x: Pixels) -> usize {
        let local_x = mouse_x - self.bounds.origin.x - self.draw_offset_x;
        if local_x <= px(0.0) {
            return 0;
        }
        self.shaped.closest_index_for_x(local_x)
    }
}

pub type ActiveTextLayoutSlot = Rc<RefCell<Option<ActiveTextLayout>>>;

#[derive(Clone, Copy)]
pub struct TextInputStyle {
    pub font_family: &'static str,
    pub font_size: f32,
    pub weight: FontWeight,
    pub color: u32,
    pub align_right: bool,
    pub optical_y_lift: f32,
}

/// Paint an active editable text line with exact blue selection highlight and crisp vertical caret.
pub fn render_active_text_canvas(
    edit: &TextEditState,
    style: TextInputStyle,
    layout_slot: ActiveTextLayoutSlot,
) -> AnyElement {
    let text = SharedString::from(edit.text.clone());
    let sel = edit.selected_range();
    let cursor = edit.cursor.min(edit.text.len());
    let has_sel = sel.start < sel.end;

    div()
        .size_full()
        .overflow_hidden()
        .child(
            canvas(
                move |bounds, window, _cx| {
                    let font = Font {
                        family: SharedString::from(style.font_family),
                        weight: style.weight,
                        ..Default::default()
                    };
                    let run = TextRun {
                        len: text.len(),
                        font,
                        color: c(style.color).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let runs = if text.is_empty() {
                        Vec::new()
                    } else {
                        vec![run]
                    };
                    let shaped =
                        window
                            .text_system()
                            .shape_line(text.clone(), px(style.font_size), &runs, None);

                    let avail_w = bounds.size.width;
                    let cursor_x = shaped.x_for_index(cursor);
                    let draw_offset_x = if style.align_right {
                        if shaped.width <= avail_w - px(2.0) {
                            avail_w - px(2.0) - shaped.width
                        } else if cursor_x > avail_w - px(3.0) {
                            avail_w - px(3.0) - cursor_x
                        } else {
                            px(0.0)
                        }
                    } else if cursor_x > avail_w - px(3.0) {
                        avail_w - px(3.0) - cursor_x
                    } else {
                        px(0.0)
                    };

                    *layout_slot.borrow_mut() = Some(ActiveTextLayout {
                        bounds,
                        shaped: shaped.clone(),
                        draw_offset_x,
                    });
                    (shaped, draw_offset_x)
                },
                move |bounds, (shaped, draw_offset_x), window, cx| {
                    let line_h = px((style.font_size + 3.0).max(15.0));
                    let text_y =
                        bounds.origin.y + (bounds.size.height - line_h) * 0.5 - px(style.optical_y_lift);
                    let base_x = bounds.origin.x + draw_offset_x;

                    // 1. Selection highlight rectangle
                    if has_sel {
                        let raw_x0 = base_x + shaped.x_for_index(sel.start);
                        let raw_x1 = base_x + shaped.x_for_index(sel.end);
                        let min_x = bounds.origin.x;
                        let max_x = bounds.origin.x + bounds.size.width;
                        let x0 = raw_x0.max(min_x).min(max_x);
                        let x1 = raw_x1.max(min_x).min(max_x);
                        if x1 > x0 {
                            let hl_h = px(style.font_size + 4.0).min(bounds.size.height - px(4.0));
                            let hl_y = bounds.origin.y + (bounds.size.height - hl_h) * 0.5;
                            window.paint_quad(quad(
                                Bounds::new(point(x0, hl_y), size(x1 - x0, hl_h)),
                                px(3.0),
                                ca(theme::BRAND_BLUE, 0.48),
                                px(0.0),
                                gpui::transparent_black(),
                                Default::default(),
                            ));
                        }
                    }

                    // 2. Crisp shaped text
                    let _ = shaped.paint(
                        point(base_x, text_y),
                        line_h,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );

                    // 3. Crisp vertical caret bar
                    let raw_cx = base_x + shaped.x_for_index(cursor);
                    let caret_x = raw_cx
                        .max(bounds.origin.x)
                        .min((bounds.origin.x + bounds.size.width - px(1.5)).max(bounds.origin.x));
                    let caret_h = px(style.font_size + 3.0).min(bounds.size.height - px(6.0));
                    let caret_y = bounds.origin.y + (bounds.size.height - caret_h) * 0.5;
                    window.paint_quad(quad(
                        Bounds::new(point(caret_x, caret_y), size(px(1.5), caret_h)),
                        px(0.75),
                        c(theme::BRAND_BLUE_LIGHT),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                },
            )
            .size_full(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_text_edit_selection_and_utf8_cyrillic() {
        let mut ed = TextEditState::new("Ночной режим".to_string(), false);
        assert!(!ed.has_selection());
        ed.select_all();
        assert_eq!(ed.selected_text(), "Ночной режим");
        ed.insert_str("День");
        assert_eq!(ed.text, "День");
        assert!(!ed.has_selection());

        ed.move_left(true, false);
        ed.move_left(true, false);
        assert_eq!(ed.selected_text(), "нь");
        ed.delete_selection();
        assert_eq!(ed.text, "Де");

        ed.move_home(false);
        ed.move_right(true, false);
        assert_eq!(ed.selected_text(), "Д");
        ed.insert_str("Т");
        assert_eq!(ed.text, "Те");
    }
}
