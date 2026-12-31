//! Lightweight native single-line `TextInput` replacing `gpui_kit::component::input`.
//! Implements GPUI's `EntityInputHandler` for full native IME composition (Vietnamese
//! IBus-Bamboo / Fcitx5-Unikey on Linux, UniKey & MS-IME on Windows), UTF-8 grapheme cursor
//! navigation, selection, clipboard (Ctrl+A/C/V/X), and Enter/Blur events.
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

/// Pure UTF-8 single-line text buffer with grapheme-safe cursor, selection, IME marked range,
/// and UTF-16 ↔ UTF-8 offset conversion for `EntityInputHandler`.
#[derive(Clone, Debug, Default)]
pub struct TextBuffer {
    text: String,
    anchor: usize,
    cursor: usize,
    marked_range: Option<Range<usize>>,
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
            marked_range: None,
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
        self.marked_range = None;
    }

    pub fn selected_range(&self) -> Range<usize> {
        let a = self.anchor.min(self.text.len());
        let b = self.cursor.min(self.text.len());
        if a <= b { a..b } else { b..a }
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected_range()]
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked_range.clone().map(|r| {
            let len = self.text.len();
            r.start.min(len)..r.end.min(len)
        })
    }

    pub fn unmark(&mut self) {
        self.marked_range = None;
    }

    pub fn select_all(&mut self) {
        self.marked_range = None;
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn offset_to_utf16(&self, utf8_offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(utf8_offset);
        self.text[..clamped].encode_utf16().count()
    }

    pub fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf16 = 0usize;
        for (idx, ch) in self.text.char_indices() {
            if utf16 >= utf16_offset {
                return idx;
            }
            utf16 += ch.len_utf16();
        }
        self.text.len()
    }

    pub fn range_to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    pub fn range_from_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn clamp_char_boundary(&self, offset: usize) -> usize {
        let mut o = offset.min(self.text.len());
        while o > 0 && !self.text.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    fn prev_grapheme(&self, offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(offset);
        self.text[..clamped]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(offset);
        self.text[clamped..]
            .grapheme_indices(true)
            .nth(1)
            .map(|(i, _)| clamped + i)
            .unwrap_or(self.text.len())
    }

    pub fn move_left(&mut self, extend: bool) {
        self.marked_range = None;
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
        self.marked_range = None;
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
        self.marked_range = None;
        self.cursor = 0;
        if !extend {
            self.anchor = 0;
        }
    }

    pub fn move_end(&mut self, extend: bool) {
        self.marked_range = None;
        self.cursor = self.text.len();
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn replace_selection(&mut self, replacement: &str) -> bool {
        let clean = Self::sanitize_single_line(replacement);
        let range = self
            .marked_range
            .take()
            .unwrap_or_else(|| self.selected_range());
        let range = self.clamp_char_boundary(range.start)..self.clamp_char_boundary(range.end);
        if range.is_empty() && clean.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), &clean);
        let new_pos = range.start + clean.len();
        self.cursor = new_pos;
        self.anchor = new_pos;
        true
    }

    pub fn replace_range_utf16(&mut self, range_utf16: Option<Range<usize>>, text: &str) -> bool {
        let range = range_utf16
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.selected_range());
        self.marked_range = None;
        let clean = Self::sanitize_single_line(text);
        let range = self.clamp_char_boundary(range.start)..self.clamp_char_boundary(range.end);
        if range.is_empty() && clean.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), &clean);
        let new_pos = range.start + clean.len();
        self.cursor = new_pos;
        self.anchor = new_pos;
        true
    }

    pub fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.selected_range());
        let clean = Self::sanitize_single_line(new_text);
        let range = self.clamp_char_boundary(range.start)..self.clamp_char_boundary(range.end);
        self.text.replace_range(range.clone(), &clean);
        let end = range.start + clean.len();
        self.marked_range = (!clean.is_empty()).then_some(range.start..end);
        if let Some(rel_sel) = new_selected_utf16 {
            let start_utf16 = self.offset_to_utf16(range.start);
            self.anchor = self.offset_from_utf16(start_utf16 + rel_sel.start);
            self.cursor = self.offset_from_utf16(start_utf16 + rel_sel.end);
        } else {
            self.anchor = end;
            self.cursor = end;
        }
    }

    pub fn set_selected_range_utf16(&mut self, range_utf16: Range<usize>) {
        let r = self.range_from_utf16(range_utf16);
        self.anchor = r.start;
        self.cursor = r.end;
    }

    pub fn backspace(&mut self) -> bool {
        self.marked_range = None;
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
        self.marked_range = None;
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
        let _blur_sub = cx.on_blur(&focus_handle, window, |this, _window, cx| {
            this.buf.unmark();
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
            "escape" | "tab" => {
                // Allow Escape (closing Command Palette / modals) and Tab to propagate.
                return;
            }
            "enter" => {
                self.buf.unmark();
                cx.emit(InputEvent::PressEnter { secondary: shift });
                cx.stop_propagation();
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
                }
                _ => {}
            }
        }
        // Printable keys & IME composition flow through GPUI's `EntityInputHandler`
        // (`replace_text_in_range` / `replace_and_mark_text_in_range`) so both Windows WM_CHAR
        // and Linux IBus-Bamboo / Fcitx5-Unikey work without double-typing.
    }
}

impl EntityInputHandler for InputState {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buf.range_from_utf16(range_utf16);
        adjusted_range.replace(self.buf.range_to_utf16(range.clone()));
        Some(self.buf.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let r = self.buf.selected_range();
        Some(UTF16Selection {
            range: self.buf.range_to_utf16(r),
            reversed: self.buf.cursor < self.buf.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buf.marked_range().map(|r| self.buf.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.buf.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.buf.replace_range_utf16(range_utf16, text) {
            cx.emit(InputEvent::Change);
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buf
            .replace_and_mark_utf16(range_utf16, new_text, new_selected_range);
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Position the OS IME candidate popup directly below the input box.
        Some(Bounds::new(
            point(element_bounds.origin.x + px(8.), element_bounds.origin.y),
            size(px(2.), element_bounds.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buf.offset_to_utf16(self.buf.cursor))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buf.set_selected_range_utf16(range_utf16);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.buf.offset_to_utf16(self.buf.text().len()))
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
        let marked = self.buf.marked_range();
        let cursor = self.buf.cursor.min(text.len());
        let has_sel = !range.is_empty();
        let focus_handle = self.focus_handle.clone();
        let entity = cx.entity().clone();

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
        } else if focused && let Some(mr) = marked.filter(|r| !r.is_empty()) {
            let before = text[..mr.start].to_string();
            let comp = text[mr.clone()].to_string();
            let after = text[mr.end..].to_string();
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
                .child(div().border_b_1().border_color(p.accent).child(comp))
                .child(div().w(px(1.5)).h(px(14.)).bg(p.accent).flex_none())
                .when(!after.is_empty(), |d| d.child(after))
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

        // Invisible full-bounds canvas registers GPUI's native `ElementInputHandler` so OS IME
        // (Linux IBus-Bamboo / Fcitx5-Unikey, Windows WM_CHAR / MS-IME) routes text here.
        let ime_hook = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if focus_handle.is_focused(window) {
                    window.handle_input(
                        &focus_handle,
                        ElementInputHandler::new(bounds, entity.clone()),
                        cx,
                    );
                }
            },
        )
        .absolute()
        .inset_0();

        div()
            .relative()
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
            .child(ime_hook)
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

    #[::core::prelude::v1::test]
    fn test_text_input_ime_utf16_marked_composition_and_commit() {
        let mut buf = TextBuffer::new("VTV ");
        // Simulate Linux IBus-Bamboo / Windows MS-IME composing "Việt"
        buf.replace_and_mark_utf16(None, "Vie", None);
        assert_eq!(buf.text(), "VTV Vie");
        assert_eq!(buf.marked_range(), Some(4..7));

        buf.replace_and_mark_utf16(None, "Việt", None);
        assert_eq!(buf.text(), "VTV Việt");
        let mr = buf.marked_range().expect("marked");
        assert_eq!(&buf.text()[mr.clone()], "Việt");
        // UTF-16 length of "VTV Việt" is 8 code units (all BMP), while UTF-8 len is 11 bytes
        assert_eq!(buf.offset_to_utf16(buf.text().len()), 8);
        assert_eq!(buf.offset_from_utf16(4), 4);

        // Commit IME composition text
        assert!(buf.replace_range_utf16(None, "Việt Nam"));
        assert_eq!(buf.text(), "VTV Việt Nam");
        assert!(buf.marked_range().is_none());
    }
}
