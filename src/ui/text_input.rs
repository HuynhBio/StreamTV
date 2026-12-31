//! Lightweight native single-line `TextInput` replacing `gpui_kit::component::input`.
//! Supports UTF-8 grapheme cursor navigation (including Vietnamese), selection, clipboard
//! (Ctrl+A/C/V/X), Enter/Blur events, and full global-shortcut isolation when focused.
use super::*;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug)]
pub enum InputEvent {
    Change,
    PressEnter {
        #[allow(dead_code)]
        secondary: bool,
    },
    Blur,
}

/// Pure UTF-8 single-line text buffer with grapheme-safe cursor and selection.
#[derive(Clone, Debug, Default)]
pub struct TextBuffer {
    text: String,
    anchor: usize,
    cursor: usize,
}

impl TextBuffer {
    #[cfg(test)]
    pub fn new(initial: &str) -> Self {
        let text = Self::sanitize_single_line(initial);
        let len = text.len();
        Self {
            text,
            anchor: len,
            cursor: len,
        }
    }

    fn sanitize_single_line(s: &str) -> String {
        s.replace(['\r', '\n'], " ")
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, s: &str) {
        self.text = Self::sanitize_single_line(s);
        let len = self.text.len();
        self.anchor = len;
        self.cursor = len;
    }

    pub fn selected_range(&self) -> Range<usize> {
        let a = self.anchor.min(self.text.len());
        let b = self.cursor.min(self.text.len());
        if a <= b { a..b } else { b..a }
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected_range()]
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    fn prev_grapheme(&self, offset: usize) -> usize {
        let clamped = offset.min(self.text.len());
        self.text[..clamped]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        let clamped = offset.min(self.text.len());
        self.text[clamped..]
            .grapheme_indices(true)
            .nth(1)
            .map(|(i, _)| clamped + i)
            .unwrap_or(self.text.len())
    }

    pub fn move_left(&mut self, extend: bool) {
        let range = self.selected_range();
        let next = if !extend && !range.is_empty() {
            range.start
        } else {
            self.prev_grapheme(self.cursor)
        };
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        let range = self.selected_range();
        let next = if !extend && !range.is_empty() {
            range.end
        } else {
            self.next_grapheme(self.cursor)
        };
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn move_home(&mut self, extend: bool) {
        self.cursor = 0;
        if !extend {
            self.anchor = 0;
        }
    }

    pub fn move_end(&mut self, extend: bool) {
        self.cursor = self.text.len();
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn replace_selection(&mut self, replacement: &str) -> bool {
        let clean = Self::sanitize_single_line(replacement);
        let range = self.selected_range();
        if range.is_empty() && clean.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), &clean);
        let new_pos = range.start + clean.len();
        self.cursor = new_pos;
        self.anchor = new_pos;
        true
    }

    pub fn backspace(&mut self) -> bool {
        let range = self.selected_range();
        if !range.is_empty() {
            return self.replace_selection("");
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = self.prev_grapheme(self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.anchor = prev;
        true
    }

    pub fn delete(&mut self) -> bool {
        let range = self.selected_range();
        if !range.is_empty() {
            return self.replace_selection("");
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = self.next_grapheme(self.cursor);
        self.text.drain(self.cursor..next);
        true
    }
}

pub struct InputState {
    focus_handle: FocusHandle,
    buf: TextBuffer,
    placeholder: SharedString,
    _blur_sub: Subscription,
}

impl InputState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let _blur_sub = cx.on_blur(&focus_handle, window, |_this, _window, cx| {
            cx.emit(InputEvent::Blur);
            cx.notify();
        });
        Self {
            focus_handle,
            buf: TextBuffer::default(),
            placeholder: SharedString::default(),
            _blur_sub,
        }
    }

    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub fn value(&self) -> SharedString {
        SharedString::from(self.buf.text().to_string())
    }

    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next: SharedString = value.into();
        if self.buf.text() == next.as_ref() {
            return;
        }
        self.buf.set_text(next.as_ref());
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &ev.keystroke;
        let cmd = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;

        match ks.key.as_str() {
            "escape" => {
                // Allow Escape to propagate (e.g. closing Command Palette or modal)
                return;
            }
            "enter" => {
                cx.emit(InputEvent::PressEnter { secondary: shift });
                cx.stop_propagation();
                return;
            }
            "tab" => {
                return;
            }
            "backspace" => {
                if self.buf.backspace() {
                    cx.emit(InputEvent::Change);
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            "delete" => {
                if self.buf.delete() {
                    cx.emit(InputEvent::Change);
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            "left" => {
                self.buf.move_left(shift);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            "right" => {
                self.buf.move_right(shift);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            "home" => {
                self.buf.move_home(shift);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            "end" => {
                self.buf.move_end(shift);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            _ => {}
        }

        if cmd && !ks.modifiers.alt {
            match ks.key.to_ascii_lowercase().as_str() {
                "a" => {
                    self.buf.select_all();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    let sel = self.buf.selected_text();
                    let to_copy = if sel.is_empty() { self.buf.text() } else { sel };
                    if !to_copy.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(to_copy.to_string()));
                    }
                    cx.stop_propagation();
                    return;
                }
                "x" => {
                    let sel = self.buf.selected_text().to_string();
                    if !sel.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(sel));
                        if self.buf.replace_selection("") {
                            cx.emit(InputEvent::Change);
                            cx.notify();
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                        && self.buf.replace_selection(&text)
                    {
                        cx.emit(InputEvent::Change);
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            }
        }

        if !cmd
            && !ks.modifiers.alt
            && let Some(ch) = ks.key_char.as_deref()
            && !ch.is_empty()
            && !ch.chars().all(char::is_control)
        {
            if self.buf.replace_selection(ch) {
                cx.emit(InputEvent::Change);
                cx.notify();
            }
            cx.stop_propagation();
        }
    }
}

impl Focusable for InputState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<InputEvent> for InputState {}

impl Render for InputState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let focused = self.focus_handle.is_focused(window);
        let text = self.buf.text();
        let range = self.buf.selected_range();
        let cursor = self.buf.cursor.min(text.len());
        let has_sel = !range.is_empty();

        let content: AnyElement = if text.is_empty() {
            div()
                .flex()
                .items_center()
                .min_w_0()
                .w_full()
                .when(focused, |d| {
                    d.child(div().w(px(1.5)).h(px(14.)).bg(p.accent).flex_none())
                })
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.text3)
                        .truncate()
                        .child(self.placeholder.clone()),
                )
                .into_any_element()
        } else if focused && has_sel {
            let before = text[..range.start].to_string();
            let sel = text[range.clone()].to_string();
            let after = text[range.end..].to_string();
            div()
                .flex()
                .items_center()
                .min_w_0()
                .w_full()
                .overflow_hidden()
                .text_size(px(12.5))
                .text_color(p.text)
                .whitespace_nowrap()
                .when(!before.is_empty(), |d| d.child(before))
                .child(div().bg(p.accent.opacity(0.32)).rounded(px(2.)).child(sel))
                .when(!after.is_empty(), |d| d.child(after))
                .into_any_element()
        } else if focused {
            let before = text[..cursor].to_string();
            let after = text[cursor..].to_string();
            div()
                .flex()
                .items_center()
                .min_w_0()
                .w_full()
                .overflow_hidden()
                .text_size(px(12.5))
                .text_color(p.text)
                .whitespace_nowrap()
                .when(!before.is_empty(), |d| d.child(before))
                .child(div().w(px(1.5)).h(px(14.)).bg(p.accent).flex_none())
                .when(!after.is_empty(), |d| d.child(after))
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .w_full()
                .text_size(px(12.5))
                .text_color(p.text)
                .truncate()
                .child(text.to_string())
                .into_any_element()
        };

        div()
            .track_focus(&self.focus_handle)
            .key_context("TextInput")
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if ev.click_count >= 2 {
                        this.buf.select_all();
                    } else {
                        this.buf.move_end(false);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .w_full()
            .h(px(30.))
            .px(px(9.))
            .rounded(px(6.))
            .bg(p.bg)
            .border_1()
            .border_color(if focused { p.border_active } else { p.border })
            .flex()
            .items_center()
            .cursor_text()
            .overflow_hidden()
            .child(content)
    }
}

#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

impl RenderOnce for Input {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn test_text_input_vietnamese_utf8_editing() {
        let mut buf = TextBuffer::new("Việt Nam 4K");
        buf.move_left(false);
        assert!(buf.backspace()); // removes '4'
        assert_eq!(buf.text(), "Việt Nam K");
        buf.select_all();
        assert!(buf.replace_selection("Truyền hình"));
        assert_eq!(buf.text(), "Truyền hình");
        // Verify grapheme-safe backspace on Vietnamese diacritics
        assert!(buf.backspace()); // removes 'h'
        assert_eq!(buf.text(), "Truyền hìn");
        buf.move_home(false);
        assert!(buf.delete()); // removes 'T'
        assert_eq!(buf.text(), "ruyền hìn");
    }
}

