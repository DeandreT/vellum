use std::sync::Arc;

pub(crate) mod font_review;
pub(crate) mod list;
pub(crate) mod numbering;
mod preview;
pub(crate) mod sources;
pub(crate) use preview::{decoder, display_image};

use editor::studio::{InsertKind, Property, Sample, Studio};
use formats::{OutputFormat, Severity};
use gpui::{
    Context, Div, ElementId, FontWeight, Image, ImageFormat, ObjectFit, RenderImage, ScrollHandle,
    Stateful, Window, div, img, prelude::*, px, rgb,
};
use ir::{Element, Unit};

use crate::{
    app::{ACCENT, BLUE, BORDER, Desktop, MUTED, SURFACE, SidePanel, TEXT},
    batch_panel,
    documents::{Action, Preferences},
    panels, sheet_panel, stage, stock_panel,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Size,
    Fill,
    Edit,
    Review,
}

pub struct Workspace {
    pub screen: Screen,
    pub previous: Screen,
    pub preferences: Preferences,
    pub active: bool,
    pub dirty: bool,
    pub picker: bool,
    pub pending: Option<Action>,
    pub mapping_source: Option<std::path::PathBuf>,
    pub output: bool,
    pub focus_first: bool,
    pub reveal_focus: bool,
    pub scroll: ScrollHandle,
    pub inspector_scroll: ScrollHandle,
    pub print_status: Option<&'static str>,
    thumbnails: Vec<Option<Arc<RenderImage>>>,
}

impl Workspace {
    pub fn new(cx: &Context<Desktop>) -> Self {
        let thumbnails = Sample::ALL
            .into_iter()
            .map(|sample| {
                let studio = Studio::new(sample).ok()?;
                let preview = studio.preview(OutputFormat::Png, studio.dpi).ok()?;
                Image::from_bytes(ImageFormat::Png, preview.bytes)
                    .to_image_data(cx.svg_renderer())
                    .ok()
                    .map(|image| {
                        thumbnail(image, if sample == Sample::Bin { 210 } else { 110 }, cx)
                    })
            })
            .collect();
        Self {
            screen: Screen::Home,
            previous: Screen::Edit,
            preferences: Preferences::load(),
            active: false,
            dirty: false,
            picker: false,
            pending: None,
            mapping_source: None,
            output: false,
            focus_first: false,
            reveal_focus: false,
            scroll: ScrollHandle::new(),
            inspector_scroll: ScrollHandle::new(),
            print_status: None,
            thumbnails,
        }
    }
    pub fn precision(&self) -> bool {
        self.preferences.advanced && self.screen == Screen::Edit
    }
}

// Average the opaque monochrome sample pixels once at card size. Sampling the
// full printer-resolution image directly loses thin strokes between texels.
// GPUI accepts encoded images; a top-down BGRA bitmap needs no new dependency.
fn thumbnail(image: Arc<RenderImage>, width: usize, cx: &Context<Desktop>) -> Arc<RenderImage> {
    let size = image.size(0);
    let (w, h) = (usize::from(size.width), usize::from(size.height));
    if w <= width {
        return image;
    }
    let height = (h * width + w / 2) / w;
    let Some(pixels) = image.as_bytes(0) else {
        return image;
    };
    let mut bmp = bitmap_header(width, height);
    for y in 0..height {
        let rows = y * h / height..(y + 1) * h / height;
        for x in 0..width {
            let cols = x * w / width..(x + 1) * w / width;
            let mut sum = 0;
            for row in rows.clone() {
                for col in cols.clone() {
                    sum += usize::from(pixels[(row * w + col) * 4]);
                }
            }
            let gray = (sum / (rows.len() * cols.len())) as u8;
            bmp.extend([gray, gray, gray, 255]);
        }
    }
    Image::from_bytes(ImageFormat::Bmp, bmp)
        .to_image_data(cx.svg_renderer())
        .unwrap_or(image)
}

fn bitmap_header(width: usize, height: usize) -> Vec<u8> {
    let mut bmp = Vec::with_capacity(54 + width * height * 4);
    bmp.extend(b"BM");
    for value in [
        54 + (width * height * 4) as i32,
        0,
        54,
        40,
        width as i32,
        -(height as i32),
    ] {
        bmp.extend(value.to_le_bytes());
    }
    bmp.extend([1, 0, 32, 0]); // one plane, 32 bits per pixel
    bmp.resize(54, 0);
    bmp
}

pub fn live(key: Property) -> bool {
    matches!(
        key,
        Property::Text | Property::ShapedLiteral | Property::RunText(_) | Property::BarcodeValue
    )
}

pub fn uses(element: &Element, name: &str) -> bool {
    let mut found = false;
    if let Some(expr) = element.content.expression() {
        expr.visit_fields(&mut |field| found |= field == name);
    }
    found
}

fn caption(name: &str) -> String {
    match name {
        "order" => "Order number".into(),
        "sscc" => "Shipping container number".into(),
        "gtin" => "Product number".into(),
        "sku" => "SKU".into(),
        "expiry" => "Expiration date".into(),
        _ => {
            let mut text = name.replace(['_', '-'], " ");
            if let Some(c) = text.get_mut(..1) {
                c.make_ascii_uppercase();
            }
            text
        }
    }
}

fn priority(name: &str) -> usize {
    [
        "destination",
        "order",
        "route",
        "units",
        "sscc",
        "location",
        "sku",
        "lot",
        "expiry",
        "gtin",
    ]
    .iter()
    .position(|&s| s == name)
    .unwrap_or(10)
}

impl Desktop {
    pub fn title(&self) -> String {
        if let Some(sample) = self.studio.sample {
            return sample.title().into();
        }
        if self.studio.is_imported() {
            return std::path::Path::new(&self.studio.source)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
        }
        self.studio.editor.template().name.clone()
    }

    pub(crate) fn repair(&self, name: &str) -> Option<String> {
        let value = self.studio.variable_text(name);
        if self.studio.variable_error(name).is_some() {
            return Some(match name {
                "units" => "Enter a whole number of units.".into(),
                "expiry" => "Use a date like 2027-12-31.".into(),
                _ => format!("Check {} before continuing.", caption(name).to_lowercase()),
            });
        }
        if name == "destination"
            && value.trim().is_empty()
            && self
                .studio
                .editor
                .template()
                .elements
                .iter()
                .any(|e| uses(e, name) && e.show_when.is_none())
        {
            return Some("Enter a destination to finish this label.".into());
        }
        if (value.trim().is_empty() || matches!(name, "sscc" | "gtin"))
            && self
                .preview_issues
                .iter()
                .any(|s| s.starts_with("Element omitted"))
        {
            let hidden = self.studio.hidden_layers();
            if self.studio.editor.template().elements.iter().any(|e| {
                uses(e, name)
                    && !hidden.contains(&e.id)
                    && self.preview_issues.iter().any(|s| s.contains(&e.id))
            }) {
                return Some(format!(
                    "Check the {} on this label.",
                    caption(name).to_lowercase()
                ));
            }
        }
        None
    }

    pub fn problem(&self) -> Option<&str> {
        self.variables
            .iter()
            .find(|(n, _)| self.repair(n).is_some())
            .map(|(name, _)| name.as_str())
    }

    pub fn focus_value(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, input)) = self.variables.iter().find(|(n, _)| n == name) {
            self.ui.reveal_focus = true;
            input.read(cx).focus.focus(window);
            cx.notify();
        }
    }

    pub(crate) fn bound_input(&self) -> Option<&(String, gpui::Entity<crate::input::InputLine>)> {
        if self.studio.editor.selection().len() != 1 {
            return None;
        }
        let el = self.studio.selected()?;
        self.variables.iter().find(|(name, _)| uses(el, name))
    }

    pub fn focus_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.studio.editor.selection().len() != 1 {
            return;
        }
        self.panel = SidePanel::Inspector;
        self.ui.output = false;
        self.ui
            .inspector_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        if let Some((_, input)) = self.bound_input() {
            input.read(cx).focus.focus(window);
        } else if !self.studio.editor.has_locked_selection()
            && let Some((_, input)) = self.properties.iter().find(|(k, _)| live(*k))
        {
            input.read(cx).focus.focus(window);
        }
        self.ui.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    pub(crate) fn navigate(&mut self, next: Screen, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if matches!(self.ui.screen, Screen::Fill | Screen::Edit) {
            self.ui.previous = self.ui.screen;
        }
        self.ui.screen = next;
        self.ui.mapping_source = None;
        self.ui.focus_first = next == Screen::Fill;
        self.drag = None;
        self.focus.focus(window);
        cx.notify();
    }
}

fn row() -> Div {
    div().flex().items_center().gap(px(10.))
}
fn column() -> Div {
    div().flex().flex_col()
}
fn title(text: impl Into<gpui::SharedString>, size: f32) -> Div {
    div()
        .when(cfg!(target_os = "linux"), |d| d.font_family("Noto Sans"))
        .text_size(px(size))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}
fn hint(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(15.))
        .text_color(rgb(MUTED))
        .child(text.into())
}
fn action(id: impl Into<ElementId>, text: impl Into<gpui::SharedString>) -> Stateful<Div> {
    panels::button(id, text, false)
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .rounded(px(8.))
        .px(px(14.))
        .py(px(9.))
        .flex()
        .items_center()
        .justify_center()
}
fn gold(id: &'static str, text: &'static str) -> Stateful<Div> {
    panels::primary(id, text)
        .when(cfg!(target_os = "linux"), |d| d.font_family("Noto Sans"))
        .font_weight(FontWeight::BOLD)
        .text_size(px(17.))
        .rounded(px(8.))
        .px(px(20.))
        .py(px(11.))
        .flex()
        .items_center()
        .justify_center()
}
fn dark(id: &'static str, text: &'static str) -> Stateful<Div> {
    // GPUI allows one hover and focus style per element. Header buttons
    // need their own contrast on navy, independent of the white panels.
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .flex_shrink_0()
        .border_1()
        .rounded(px(8.))
        .px(px(14.))
        .py(px(9.))
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
        .bg(rgb(0x18212d))
        .text_color(rgb(SURFACE))
        .border_color(rgb(0x526071))
        .focus(|s| s.border_color(rgb(ACCENT)).border_2())
        .hover(|s| s.bg(rgb(0x31425a)))
}

fn header(v: &Desktop, wide: bool, cx: &mut Context<Desktop>) -> Div {
    let home = matches!(v.ui.screen, Screen::Home | Screen::Size);
    let edit = v.ui.screen == Screen::Edit;
    row()
        .bg(rgb(0x18212d))
        .text_color(rgb(SURFACE))
        .px(px(24.))
        .h(px(70.))
        .flex_shrink_0()
        .child(
            row()
                .size(px(36.))
                .rounded(px(9.))
                .bg(rgb(ACCENT))
                .text_color(rgb(TEXT))
                .justify_center()
                .child(title("V", 25.)),
        )
        .when(wide || home, |d| d.child(title("Vellum Studio", 20.)))
        .when(!home, |d| {
            d.child(
                dark("home", "Home")
                    .on_click(cx.listener(|v, _, w, cx| v.navigate(Screen::Home, w, cx))),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .when(!home, |d| d.pl(px(12.)).child(title(v.title(), 18.))),
        )
        .when(home, |d| {
            d.child(
                div()
                    .text_size(px(15.))
                    .text_color(rgb(0xd2dbe5))
                    .child("Working on this device"),
            )
        })
        .when(edit, |d| {
            d.child(
                dark("undo", "Undo")
                    .when(!v.studio.editor.can_undo(), |d| d.opacity(0.55))
                    .on_click(cx.listener(|v, _, _, cx| v.history(false, cx))),
            )
            .child(
                dark("redo", "Redo")
                    .when(!v.studio.editor.can_redo(), |d| d.opacity(0.55))
                    .on_click(cx.listener(|v, _, _, cx| v.history(true, cx))),
            )
        })
        .when(v.ui.screen == Screen::Fill, |d| {
            d.when(!v.variables.is_empty(), |d| {
                d.child(
                    dark("use-list", "Use a list").on_click(cx.listener(|v, _, w, cx| {
                        numbering::open(v, w, cx);
                    })),
                )
            })
            .child(
                dark("edit", "Edit layout")
                    .on_click(cx.listener(|v, _, w, cx| v.navigate(Screen::Edit, w, cx))),
            )
            .child(
                dark("advanced", "Advanced").on_click(cx.listener(|v, _, w, cx| {
                    v.ui.preferences.advanced = true;
                    if v.ui.preferences.store().is_err() {
                        v.notice = "Advanced is on for this session.".into();
                    }
                    v.navigate(Screen::Edit, w, cx);
                })),
            )
        })
        .when(!home, |d| {
            d.child(
                dark("save", "Save label")
                    .on_click(cx.listener(|v, _, _, cx| v.save_copy(false, cx))),
            )
        })
        .when(edit, |d| d.child(review_button(v, cx)))
}

fn review_button(v: &Desktop, cx: &mut Context<Desktop>) -> Stateful<Div> {
    if let Some(name) = v.problem() {
        return action(
            "fix-field",
            if name == "sscc" {
                "Fix container number →".into()
            } else {
                format!("Fix {}  →", caption(name).to_lowercase())
            },
        )
        .text_color(rgb(0x992c1b))
        .bg(rgb(0xffeee7))
        .border_color(rgb(0xd89180))
        .py(px(12.))
        .on_click(cx.listener(|v, _, w, cx| v.navigate(Screen::Fill, w, cx)));
    }
    gold("review", "Review  →").on_click(cx.listener(|v, _, w, cx| {
        if v.problem().is_some() {
            v.navigate(Screen::Fill, w, cx);
        } else {
            v.navigate(Screen::Review, w, cx);
        }
    }))
}

fn home(v: &Desktop, width: f32, cx: &mut Context<Desktop>) -> Div {
    let wide = width >= 1120.;
    let mut cards = div().flex().gap(px(if wide { 20. } else { 12. }));
    for (i, bg) in [0xdbe9f6, 0xd9ece2, 0xf5e4cd, 0xecece6]
        .into_iter()
        .enumerate()
    {
        let sample = Sample::ALL.get(i).copied();
        let height = if wide { 202. } else { 158. };
        let art = row()
            .h(px(height))
            .justify_center()
            .bg(rgb(bg))
            .when_some(v.ui.thumbnails.get(i).and_then(Clone::clone), |d, image| {
                let bin = sample == Some(Sample::Bin);
                d.child(
                    div()
                        .shadow_md()
                        .bg(rgb(SURFACE))
                        .w(px(if bin { height * 1.04 } else { height * 0.54 }))
                        .h(px(if bin { height * 0.468 } else { height * 0.81 }))
                        .child(img(image).size_full().object_fit(ObjectFit::Contain)),
                )
            })
            .when(sample.is_none(), |d| {
                d.child(
                    row()
                        .w(px(84.))
                        .h(px(126.))
                        .justify_center()
                        .bg(rgb(BASE_PAPER))
                        .border_2()
                        .border_color(rgb(0xabb5bd))
                        .text_color(rgb(MUTED))
                        .child(title("+", 34.)),
                )
            });
        let name = sample.map_or("Blank label", Sample::title);
        let size = sample.map_or("Choose a size", |s| {
            s.descriptor().split(" · ").next().unwrap()
        });
        cards = cards.child(
            column()
                .id(("sample", i))
                .tab_index(0)
                .flex_1()
                .min_w(px(0.))
                .bg(rgb(SURFACE))
                .rounded(px(15.))
                .overflow_hidden()
                .border_1()
                .border_color(rgb(BORDER))
                .hover(|s| s.border_color(rgb(BLUE)).shadow_md())
                .focus(|s| s.border_2().border_color(rgb(BLUE)))
                .cursor_pointer()
                .child(art)
                .child(
                    row()
                        .justify_between()
                        .p(px(if wide { 18. } else { 12. }))
                        .child(
                            column()
                                .gap(px(5.))
                                .child(title(name, if wide { 19. } else { 16. }))
                                .child(hint(size)),
                        )
                        .child(hint("→")),
                )
                .on_click(cx.listener(move |v, _, w, cx| match sample {
                    Some(s) => v.request(Action::Sample(s), cx),
                    None => v.navigate(Screen::Size, w, cx),
                })),
        );
    }
    let mut body = column()
        .w_full()
        .max_w(px(1220.))
        .px(px(if wide { 48. } else { 30. }))
        .py(px(if wide { 36. } else { 22. }))
        .gap(px(24.))
        .child(
            row()
                .justify_between()
                .child(
                    column()
                        .gap(px(6.))
                        .child(title(
                            "What are you labeling?",
                            if wide { 41. } else { 33. },
                        ))
                        .child(hint(
                            "Start with a design or open a .vellum, .vpack or .btw file.",
                        )),
                )
                .child(
                    gold("open", "Open label")
                        .on_click(cx.listener(|v, _, _, cx| v.request(Action::Open, cx))),
                ),
        )
        .child(cards);
    if v.ui.active {
        body = body.child(
            row()
                .justify_between()
                .p(px(13.))
                .bg(rgb(0xe8f1fc))
                .rounded(px(10.))
                .child(title(
                    if v.ui.dirty {
                        "Unsaved changes"
                    } else {
                        "Current label"
                    },
                    16.,
                ))
                .child(div().flex_1().truncate().child(v.title()))
                .child(
                    action("resume", "Return to label")
                        .on_click(cx.listener(|v, _, w, cx| v.navigate(v.ui.previous, w, cx))),
                ),
        );
    }
    body = body.child(title("Recent labels", 23.));
    if v.ui.preferences.recent.is_empty() {
        body = body.child(hint("Labels you open or save will appear here."));
    }
    for (i, path) in v.ui.preferences.recent.iter().cloned().enumerate() {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        body = body.child(
            action(("recent", i), name)
                .justify_between()
                .child("→")
                .on_click(
                    cx.listener(move |v, _, _, cx| v.request(Action::Recent(path.clone()), cx)),
                ),
        );
    }
    div().flex().justify_center().child(body)
}

const BASE_PAPER: u32 = 0xfafaf8;

fn size_picker(v: &Desktop, cx: &mut Context<Desktop>) -> Div {
    let sizes = [
        ("4 × 6 in", "4", "6", Unit::In),
        ("4 × 2 in", "4", "2", Unit::In),
        ("100 × 45 mm", "100", "45", Unit::Mm),
    ];
    column()
        .items_center()
        .p(px(22.))
        .gap(px(16.))
        .child(title("Blank label", 28.))
        .child(
            row().children(sizes.into_iter().map(|(title, width, height, unit)| {
                action(title, title).on_click(cx.listener(move |v, _, _, cx| {
                    v.label_unit = unit;
                    v.label_width
                        .update(cx, |f, cx| f.set_text(width.into(), cx));
                    v.label_height
                        .update(cx, |f, cx| f.set_text(height.into(), cx));
                    cx.notify();
                }))
            })),
        )
        .child(
            row().items_start().child(panels::new_label(v, cx)).child(
                column()
                    .gap(px(12.))
                    .child(hint("Choose a size or enter your own."))
                    .child(
                        action("cancel-size", "Cancel")
                            .on_click(cx.listener(|v, _, w, cx| v.navigate(Screen::Home, w, cx))),
                    ),
            ),
        )
}

fn edit_bar(v: &Desktop, cx: &mut Context<Desktop>) -> Div {
    let mut bar = row()
        .flex_shrink_0()
        .h(px(60.))
        .px(px(18.))
        .bg(rgb(SURFACE))
        .border_b_1()
        .border_color(rgb(BORDER));
    if !v.variables.is_empty() {
        bar = bar.child(
            action("fill", "Quick Fill")
                .on_click(cx.listener(|v, _, w, cx| v.navigate(Screen::Fill, w, cx))),
        );
    }
    for (text, kind) in [
        ("Text", InsertKind::Text),
        ("Barcode", InsertKind::Barcode),
        ("Rectangle", InsertKind::Rectangle),
        ("Line", InsertKind::Line),
    ] {
        bar = bar.child(action(text, text).on_click(cx.listener(move |v, _, w, cx| {
            v.panel = SidePanel::Inspector;
            v.ui.output = false;
            v.edit(cx, |s| s.insert(kind));
            v.focus_selection(w, cx);
        })));
    }
    bar.child(div().flex_1()).child(
        action(
            "advanced",
            if v.ui.precision() {
                "Advanced  ·  On"
            } else {
                "Advanced  ·  Off"
            },
        )
        .when(v.ui.precision(), |d| {
            d.bg(rgb(0xe2efff)).text_color(rgb(BLUE))
        })
        .on_click(cx.listener(|v, _, w, cx| {
            v.ui.preferences.advanced = !v.ui.preferences.advanced;
            if v.ui.preferences.store().is_err() {
                v.notice = "This preference applies only to this session.".into();
            }
            v.focus.focus(w);
            cx.notify();
        })),
    )
}

fn form(v: &Desktop, focused: Option<&str>, width: f32, cx: &mut Context<Desktop>) -> Div {
    let edit = v.ui.screen == Screen::Edit;
    let selected = v.studio.selected().filter(|_| edit);
    let bound = v.bound_input().filter(|_| edit);
    let mut fields = column().flex_shrink_0().gap(px(17.)).child(title(
        if edit {
            "Label details".to_string()
        } else {
            v.title()
        },
        25.,
    ));
    if !edit {
        fields = fields.child(hint("Quick Fill"));
    }
    if v.studio.is_btw_form() {
        fields = fields.child(sources::panel(v, cx));
    }
    if let Some(el) = selected {
        if let Some((name, input)) = bound {
            fields = fields.child(value_group(v, name, input, focused));
        }
        if v.studio.editor.has_locked_selection() {
            fields = fields.child(hint("Locked. Use Advanced to unlock."));
        } else {
            for (key, input) in &v.properties {
                if live(*key) || matches!(key, Property::TextSize | Property::ShapedSize) {
                    let label = match key {
                        Property::BarcodeValue => "Barcode number",
                        Property::TextSize | Property::ShapedSize => {
                            "Text size (mm) · Enter to apply"
                        }
                        _ => "Text",
                    };
                    fields = fields.child(
                        column()
                            .flex_shrink_0()
                            .gap(px(6.))
                            .child(title(label, 15.))
                            .child(input.clone()),
                    );
                }
            }
            fields = fields.child(
                row()
                    .flex_wrap()
                    .child(
                        action("duplicate", "Duplicate").on_click(cx.listener(|v, _, _, cx| {
                            v.edit(cx, |s| Ok(s.editor.duplicate_selection()?))
                        })),
                    )
                    .child(action("rotate", "Rotate").on_click(
                        cx.listener(|v, _, _, cx| v.edit(cx, |s| Ok(s.editor.turn_selection()?))),
                    ))
                    .child(action("remove", "Remove").on_click(
                        cx.listener(|v, _, _, cx| v.edit(cx, |s| Ok(s.editor.delete_selection()?))),
                    )),
            );
        }
        if el.show_when.is_some() {
            fields = fields.child(hint(if v.studio.hidden_layers().contains(&el.id) {
                "Hidden for this record. The visibility rule is still active."
            } else {
                "Visible for this record. The visibility rule is active."
            }));
        }
    } else if edit {
        fields = fields.child(hint(if v.studio.editor.template().elements.is_empty() {
            "Add text, a barcode or a shape to start."
        } else {
            "Select an item on the label to edit it here."
        }));
    }
    // The heading and selection controls are one child. Each following child
    // includes the field label, input and repair hint, so Tab reveals all three.
    let mut fields = column()
        .id("details")
        .track_scroll(&v.ui.scroll)
        .overflow_y_scroll()
        .flex_1()
        .min_h(px(0.))
        .gap(px(17.))
        .p(px(if width > 350. { 26. } else { 18. }))
        .child(fields);
    let mut inputs = v
        .variables
        .iter()
        .filter(|(name, _)| bound.is_none_or(|(n, _)| n != name))
        .collect::<Vec<_>>();
    if v.ui.reveal_focus && bound.is_some_and(|(n, _)| focused == Some(n.as_str())) {
        v.ui.scroll.set_offset(gpui::point(px(0.), px(0.)));
    }
    inputs.sort_by_key(|(n, _)| (!selected.is_some_and(|e| uses(e, n)), priority(n)));
    for (index, (name, input)) in inputs.into_iter().enumerate() {
        if v.ui.reveal_focus && focused == Some(name.as_str()) {
            if index == 0 && !edit {
                v.ui.scroll.set_offset(gpui::point(px(0.), px(0.)));
            } else {
                v.ui.scroll.scroll_to_item(index + 1);
            }
        }
        fields = fields.child(value_group(v, name, input, focused));
    }
    column()
        .w(px(width))
        .flex_shrink_0()
        .bg(rgb(SURFACE))
        .border_x_1()
        .border_color(rgb(BORDER))
        .child(fields)
        .when(!edit, |d| {
            d.child(
                column()
                    .flex_shrink_0()
                    .p(px(20.))
                    .child(review_button(v, cx)),
            )
        })
}

fn value_group(
    v: &Desktop,
    name: &str,
    input: &gpui::Entity<crate::input::InputLine>,
    focused: Option<&str>,
) -> Div {
    if !v.studio.btw_choices().is_empty() {
        return column()
            .child(title(caption(name), 16.))
            .child(hint(v.studio.variable_text(name)));
    }
    let problem = v.repair(name);
    let tone = if problem.is_some() {
        0xa73524
    } else if focused == Some(name) {
        BLUE
    } else {
        TEXT
    };
    let mut group = column()
        .gap(px(7.))
        .flex_shrink_0()
        .child(title(caption(name), 16.).text_color(rgb(tone)))
        .child(input.clone());
    if let Some(message) = problem {
        group = group.child(hint(message).text_color(rgb(tone)));
    } else if name == "sscc" {
        group = group.child(hint("Keep all 18 digits, including leading zeros."));
    } else if name == "expiry" {
        group = group.child(hint("Year-month-day, for example 2027-12-31."));
    }
    group
}

fn review(v: &Desktop, cx: &mut Context<Desktop>) -> Div {
    let mut panel = column()
        .id("review-details")
        .overflow_y_scroll()
        .w(px(350.))
        .bg(rgb(SURFACE))
        .p(px(26.))
        .gap(px(18.))
        .child(title("Review your label", 24.))
        .child(hint("1 label · PDF file on this device"))
        .child(hint(
            "Choose a folder when you save. No print job will be sent.",
        ))
        .child(title(v.title(), 18.));
    let result = (!v.updating_preview()).then(|| v.studio.render(OutputFormat::Pdf));
    match result {
        None => panel = panel.child(hint("Updating preview…")),
        Some(Ok(pdf)) => {
            let mut unsupported = false;
            for d in pdf
                .diagnostics
                .iter()
                .chain(v.studio.editor.import_diagnostics())
                .filter(|d| d.severity != Severity::Info)
            {
                unsupported |= d.severity == Severity::Unsupported;
                panel = panel.child(hint(d.message.clone()).text_color(rgb(0x854400)));
            }
            if unsupported {
                panel = panel.child(
                    hint("PDF unavailable. Resolve unsupported features in Advanced.")
                        .text_color(rgb(0xa73524)),
                );
            } else if v.problem().is_none() {
                panel = panel.child(
                    gold("pdf", "Save PDF")
                        .on_click(cx.listener(|v, _, _, cx| v.save_copy(true, cx))),
                );
            }
        }
        Some(Err(error)) => {
            panel = panel
                .child(
                    hint("This PDF is not ready. Check the label details before saving.")
                        .text_color(rgb(0xa73524)),
                )
                .child(hint(error.to_string()))
        }
    }
    div().flex().child(
        panel
            .child(hint("Save label keeps an editable copy."))
            .child(
                action("back", "Back to label")
                    .on_click(cx.listener(|v, _, w, cx| v.navigate(v.ui.previous, w, cx))),
            ),
    )
}

fn technical(v: &Desktop, cx: &mut Context<Desktop>) -> gpui::AnyElement {
    match (v.panel, &v.sheet, &v.stock, &v.batch) {
        (SidePanel::NewLabel, ..) => panels::new_label(v, cx).into_any_element(),
        (SidePanel::Import, ..) => panels::import_panel(v, cx).into_any_element(),
        (SidePanel::Sheet, Some(p), _, _) => sheet_panel::render(v, p, cx).into_any_element(),
        (SidePanel::Stock, _, Some(p), _) => stock_panel::render(p, cx).into_any_element(),
        (SidePanel::Batch, _, _, Some(p)) => batch_panel::render(v, p, cx).into_any_element(),
        _ if v.ui.output => panels::outputs(v, cx).into_any_element(),
        _ => panels::inspector(v, cx).into_any_element(),
    }
}

pub fn render(v: &mut Desktop, w: &mut Window, cx: &mut Context<Desktop>) -> Div {
    let viewport = w.viewport_size();
    let width = f32::from(viewport.width);
    let advanced = v.ui.precision();
    let screen = v.ui.screen;
    let edit = screen == Screen::Edit;
    let mut root = column().size_full().text_size(px(16.));
    if v.ui.picker {
        // The invoking button may disappear during the dialog. Keep keyboard
        // shortcuts on the root when the platform hands focus back.
        v.focus.focus(w);
        return root
            .items_center()
            .justify_center()
            .child(title("Waiting for the file chooser…", 22.));
    }
    if let Some(panel) = &v.font_review {
        return font_review::render(panel, cx);
    }
    if v.list.is_some() {
        return list::render(v, w, cx);
    }
    if let Some(job) = &v.numbering {
        return numbering::panel(job, &v.studio, cx);
    }
    if v.ui.pending.is_some() {
        return root
            .items_center()
            .justify_center()
            .gap(px(18.))
            .child(title("Replace your unsaved label?", 26.))
            .child(hint("Return to your label to save an editable copy first."))
            .child(
                row()
                    .child(
                        gold("keep", "Return to label").on_click(cx.listener(|v, _, w, cx| {
                            v.ui.pending = None;
                            let target = if matches!(
                                v.ui.screen,
                                Screen::Home | Screen::Size | Screen::Review
                            ) {
                                v.ui.previous
                            } else {
                                v.ui.screen
                            };
                            v.navigate(target, w, cx);
                        })),
                    )
                    .child(
                        action("discard", "Replace without saving").on_click(cx.listener(
                            |v, _, _, cx| {
                                if let Some(a) = v.ui.pending.take() {
                                    v.replace(a, cx);
                                }
                            },
                        )),
                    ),
            );
    }
    root = root.child(header(v, width > 1060., cx));
    if let Some(status) = v.ui.print_status {
        root = root.child(
            hint(status)
                .bg(rgb(0xffebcf))
                .text_color(rgb(0x854400))
                .p(px(8.)),
        );
    }
    if let Some(source) = v.ui.mapping_source.clone() {
        root = root.child(
            row()
                .px(px(24.))
                .py(px(7.))
                .bg(rgb(0xfff4df))
                .child(
                    hint(v.notice.clone())
                        .flex_1()
                        .min_w(px(0.))
                        .text_color(rgb(0x754211)),
                )
                .child(action("map-btw", "Choose mapping JSON").on_click(
                    cx.listener(move |v, _, _, cx| v.request(Action::MapBtw(source.clone()), cx)),
                )),
        );
    } else if !v.notice.is_empty() && !advanced {
        root = root.child(
            hint(v.notice.clone())
                .bg(rgb(0xfff4df))
                .text_color(rgb(0x754211))
                .px(px(24.))
                .py(px(7.)),
        );
    }
    if matches!(screen, Screen::Home | Screen::Size) {
        return root.child(
            div()
                .id("start")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .child(if screen == Screen::Home {
                    home(v, width, cx)
                } else {
                    size_picker(v, cx)
                }),
        );
    }
    if edit {
        root = root.child(edit_bar(v, cx));
    }
    if advanced {
        root = root.child(panels::toolbar(v, cx));
    }
    if !v.studio.save_defaults || !v.studio.editor.preview_record().is_empty() {
        root = root.child(
            hint("Preview only: Save label keeps the design defaults. The PDF uses the preview values.")
                .p(px(8.)).bg(rgb(0xffefce)).text_color(rgb(0x854400)),
        );
    }
    let problem = v.problem().map(str::to_owned);
    if let Some(name) = problem.clone().filter(|_| screen != Screen::Fill) {
        root = root.child(
            action("repair", format!("Check {}  →", caption(&name)))
                .text_color(rgb(0xa73524))
                .bg(rgb(0xffeee7))
                .on_click(cx.listener(|v, _, w, cx| v.navigate(Screen::Fill, w, cx))),
        );
    } else if !v.preview_issues.is_empty()
        || v.studio
            .editor
            .import_diagnostics()
            .iter()
            .any(|d| d.severity != Severity::Info)
    {
        let message = if v
            .preview_issues
            .iter()
            .any(|s| s.starts_with("Element omitted"))
        {
            "Some parts of this label are missing. Check the details in Advanced."
        } else {
            "This label has warnings. Check the details in Advanced."
        };
        root = root.child(
            hint(message)
                .p(px(8.))
                .bg(rgb(0xffefce))
                .text_color(rgb(0x854400)),
        );
    }
    for input in v
        .variables
        .iter()
        .map(|(_, f)| f)
        .chain(v.properties.iter().map(|(_, f)| f))
    {
        if input.read(cx).roomy == advanced {
            input.update(cx, |f, _| f.roomy = !advanced);
        }
    }
    if v.ui.focus_first && v.studio.btw_choices().is_empty() {
        v.ui.focus_first = false;
        if let Some(n) = problem.clone().or_else(|| {
            v.variables
                .iter()
                .min_by_key(|(n, _)| priority(n))
                .map(|(n, _)| n.clone())
        }) {
            v.focus_value(&n, w, cx);
        }
    }
    let focused = v
        .variables
        .iter()
        .find(|(_, f)| f.read(cx).focus.is_focused(w))
        .map(|(n, _)| n.as_str());
    let side = if advanced {
        578.
    } else if screen == Screen::Review {
        350.
    } else if edit {
        (width * 0.29).clamp(315., 410.)
    } else {
        (width * 0.38).clamp(344., 490.)
    };
    let stage = stage::render(v, viewport, side, focused.or(problem.as_deref()), cx);
    let body = div().flex().flex_1().min_h(px(0.)).overflow_hidden();
    let result = root
        .child(match screen {
            Screen::Fill => body.child(form(v, focused, side, cx)).child(stage),
            Screen::Review => body.child(stage).child(review(v, cx)),
            _ if advanced => body
                .child(panels::catalog(v, cx))
                .child(stage)
                .child(technical(v, cx)),
            _ => body.child(stage).child(form(v, focused, side, cx)),
        })
        .when(advanced, |d| d.child(panels::status(v)));
    v.ui.reveal_focus = false;
    result
}
