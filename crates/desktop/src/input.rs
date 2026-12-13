use std::ops::Range;

use gpui::{
    Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Render,
    ShapedLine, TextRun, UTF16Selection, Window, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};

#[derive(Clone)]
pub enum FieldEvent {
    Focus,
    Changed(String),
    Commit(String),
}

pub struct InputLine {
    text: String,
    placeholder: &'static str,
    pub focus: FocusHandle,
    pub roomy: bool,
    pub large: bool,
    cursor: usize,
    anchor: usize,
    marked: Option<Range<usize>>,
    layout: Option<(ShapedLine, Bounds<Pixels>, Pixels)>,
    selecting: bool,
}

impl EventEmitter<FieldEvent> for InputLine {}

impl InputLine {
    pub fn new(text: String, placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        let end = text.len();
        Self {
            text,
            placeholder,
            focus: cx.focus_handle().tab_stop(true),
            roomy: false,
            large: false,
            cursor: end,
            anchor: end,
            marked: None,
            layout: None,
            selecting: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text != self.text {
            self.text = text;
            self.cursor = self.text.len();
            self.anchor = self.cursor;
            self.marked = None;
            self.layout = None;
            cx.notify();
        }
    }

    fn range(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    fn into_byte(text: &str, utf16: usize) -> usize {
        let mut units = 0;
        for (index, ch) in text.char_indices() {
            if units + ch.len_utf16() > utf16 {
                return index;
            }
            units += ch.len_utf16();
        }
        text.len()
    }

    fn utf16_index(&self, index: usize) -> usize {
        self.text[..index].encode_utf16().count()
    }

    fn range_from_platform(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|r| Self::into_byte(&self.text, r.start)..Self::into_byte(&self.text, r.end))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.range())
    }

    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), new);
        self.cursor = range.start + new.len();
        self.anchor = self.cursor;
        self.marked = None;
        self.layout = None;
        cx.emit(FieldEvent::Changed(self.text.clone()));
        cx.notify();
    }

    fn index_at(&self, x: Pixels) -> usize {
        let Some((layout, bounds, offset)) = &self.layout else {
            return self.text.len();
        };
        if self.text.is_empty() {
            return 0;
        }
        layout.closest_index_for_x(x - bounds.left() + *offset)
    }

    fn move_cursor(&mut self, offset: usize, extend: bool) {
        self.cursor = offset;
        if !extend {
            self.anchor = offset;
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke.key;
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.control || modifiers.platform;
        if command {
            match key.as_str() {
                "a" => {
                    self.anchor = 0;
                    self.cursor = self.text.len();
                }
                "c" | "x" => {
                    let range = self.range();
                    if !range.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.text[range.clone()].into(),
                        ));
                        if key == "x" {
                            self.replace(range, "", cx);
                        }
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.replace(self.range(), &text, cx);
                    }
                }
                _ => return,
            }
        } else {
            let shift = modifiers.shift;
            let left = self.text[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(offset, _)| offset);
            let right = self.cursor
                + self.text[self.cursor..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8);
            let selection = self.range();
            match key.as_str() {
                "left" => self.move_cursor(
                    if !shift && !selection.is_empty() {
                        selection.start
                    } else {
                        left
                    },
                    shift,
                ),
                "right" => self.move_cursor(
                    if !shift && !selection.is_empty() {
                        selection.end
                    } else {
                        right
                    },
                    shift,
                ),
                "home" => self.move_cursor(0, shift),
                "end" => self.move_cursor(self.text.len(), shift),
                "up" | "down" => (),
                "backspace" => self.replace(
                    if selection.is_empty() {
                        left..self.cursor
                    } else {
                        selection
                    },
                    "",
                    cx,
                ),
                "delete" => self.replace(
                    if selection.is_empty() {
                        self.cursor..right
                    } else {
                        selection
                    },
                    "",
                    cx,
                ),
                "enter" => cx.emit(FieldEvent::Commit(self.text.clone())),
                _ => return,
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for InputLine {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let start = Self::into_byte(&self.text, range.start);
        let end = Self::into_byte(&self.text, range.end);
        *actual = Some(self.utf16_index(start)..self.utf16_index(end));
        self.text.get(start..end).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = self.range();
        Some(UTF16Selection {
            range: self.utf16_index(range.start)..self.utf16_index(range.end),
            reversed: self.cursor < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|r| self.utf16_index(r.start)..self.utf16_index(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            cx.emit(FieldEvent::Changed(self.text.clone()));
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(self.range_from_platform(range), new, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_from_platform(range);
        self.text.replace_range(range.clone(), new);
        self.marked = (!new.is_empty()).then_some(range.start..range.start + new.len());
        let selection = selection.map_or(new.len()..new.len(), |r| {
            Self::into_byte(new, r.start)..Self::into_byte(new, r.end)
        });
        self.anchor = range.start + selection.start;
        self.cursor = range.start + selection.end;
        self.layout = None;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, bounds, offset) = self.layout.as_ref()?;
        let left = line.x_for_index(Self::into_byte(&self.text, range.start));
        let right = line.x_for_index(Self::into_byte(&self.text, range.end));
        Some(Bounds::new(
            point(bounds.left() + left - *offset, bounds.top()),
            size(right - left, bounds.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16_index(self.index_at(point.x)))
    }
}

impl Render for InputLine {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (height, line_height) = if self.large {
            (50., 32.)
        } else if self.roomy {
            (46., 26.)
        } else {
            (32., 20.)
        };
        let input = cx.entity();
        let paint_input = input.clone();
        let focused = self.focus.is_focused(window);
        div()
            .id("vellum-input")
            .track_focus(&self.focus)
            .border_1()
            .border_color(rgb(if focused { 0x1463df } else { 0xb4c1cc }))
            .when(focused, |d| d.border_2())
            .rounded(px(7.0))
            .bg(rgb(0xffffff))
            .h(px(height))
            .flex_shrink_0()
            .px(px(if self.roomy { 13. } else { 7. }))
            .flex()
            .items_center()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|field, event: &MouseDownEvent, window, cx| {
                    field.focus.focus(window);
                    cx.emit(FieldEvent::Focus);
                    field.move_cursor(field.index_at(event.position.x), event.modifiers.shift);
                    field.selecting = true;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|field, event: &MouseMoveEvent, _, cx| {
                if field.selecting && event.dragging() {
                    field.move_cursor(field.index_at(event.position.x), true);
                    cx.notify();
                } else {
                    field.selecting = false;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|field, _, _, _| field.selecting = false),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let field = input.read(cx);
                        let placeholder = field.text.is_empty();
                        let text = if placeholder {
                            field.placeholder
                        } else {
                            field.text.as_str()
                        };
                        let run = TextRun {
                            len: text.len(),
                            font: window.text_style().font(),
                            color: rgb(if placeholder { 0x657588 } else { 0x182434 }).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        // Preserve byte offsets and the underlying text while shaping one line.
                        let line = window.text_system().shape_line(
                            text.replace(['\r', '\n', '\t'], " ").into(),
                            px(if field.large {
                                20.
                            } else if field.roomy {
                                17.
                            } else {
                                13.
                            }),
                            &[run],
                            None,
                        );
                        let cursor = if placeholder {
                            px(0.0)
                        } else {
                            line.x_for_index(field.cursor)
                        };
                        let offset = (cursor + px(2.0) - bounds.size.width).max(px(0.0));
                        (line, offset, cursor)
                    },
                    move |bounds, (line, offset, cursor), window, cx| {
                        let field = paint_input.read(cx);
                        let focus = field.focus.clone();
                        let selection = field.range();
                        let select = !selection.is_empty() && focus.is_focused(window);
                        let x = bounds.left() - offset;
                        if select {
                            let left = line.x_for_index(selection.start);
                            let right = line.x_for_index(selection.end);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x + left, bounds.top()),
                                    size(right - left, bounds.size.height),
                                ),
                                rgb(0xcde2ff),
                            ));
                        }
                        let _ = line.paint(point(x, bounds.top()), bounds.size.height, window, cx);
                        if selection.is_empty() && focus.is_focused(window) {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x + cursor, bounds.top() + px(2.0)),
                                    size(px(1.0), bounds.size.height - px(4.0)),
                                ),
                                rgb(0x145aba),
                            ));
                        }
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, paint_input.clone()),
                            cx,
                        );
                        paint_input
                            .update(cx, |field, _| field.layout = Some((line, bounds, offset)));
                    },
                )
                .w_full()
                .h(px(line_height)),
            )
    }
}
