use editor::studio::stock::{STOCK_FEEDS, STOCK_ORIENTATIONS, StockField};
use gpui::{App, Context, Entity, div, prelude::*, px, rgb};
use ir::{Orientation, StockProfile, Template};

use crate::{
    app::{BORDER, Desktop, MUTED, SURFACE},
    input::InputLine,
    panels::{button, heading, label, primary},
};

pub struct StockPanel {
    fields: [Entity<InputLine>; StockField::ALL.len()],
    orientation: Orientation,
    profile: StockProfile,
}

impl StockPanel {
    pub fn new(template: &Template, cx: &mut Context<Desktop>) -> Self {
        let profile = template.stock_profile.unwrap_or_default();
        Self {
            fields: StockField::ALL.map(|field| {
                cx.new(|cx| InputLine::new(field.text(template.stock, profile), field.title(), cx))
            }),
            orientation: template.stock.orientation,
            profile,
        }
    }

    pub fn values(&self, cx: &App) -> (Orientation, StockProfile, [String; StockField::ALL.len()]) {
        (
            self.orientation,
            self.profile,
            self.fields
                .each_ref()
                .map(|input| input.read(cx).text().to_owned()),
        )
    }
}

pub fn render(panel: &StockPanel, cx: &mut Context<Desktop>) -> impl IntoElement {
    div()
        .id("label-stock-panel")
        .w(px(353.0))
        .flex_shrink_0()
        .overflow_y_scroll()
        .bg(rgb(SURFACE))
        .border_l_1()
        .border_color(rgb(BORDER))
        .p(px(11.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(heading("STOCK", "Label stock"))
        .child(
            div().text_size(px(11.0)).text_color(rgb(MUTED)).child(
                "Safe margins use the displayed orientation. Set an inset rectangle for irregular cuts or preprinted artwork.",
            ),
        )
        .child(div().flex().gap(px(6.0)).children(
            STOCK_ORIENTATIONS.into_iter().enumerate().map(|(i, (orientation, title))| {
                button(("stock-orientation", i), title, panel.orientation == orientation)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(panel) = &mut view.stock {
                            panel.orientation = orientation;
                            cx.notify();
                        }
                    }))
            }),
        ))
        .child(div().flex().flex_wrap().gap(px(6.0)).children(
            StockField::ALL.into_iter().zip(&panel.fields).map(|(field, input)| {
                div().w(px(148.0)).child(label(field.title(), input.clone()))
            }),
        ))
        .child(div().flex().flex_wrap().gap(px(6.0)).children(
            STOCK_FEEDS.into_iter().enumerate().map(|(i, (feed, title))| {
                button(("stock-feed", i), title, panel.profile.feed == feed)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(panel) = &mut view.stock {
                            panel.profile.feed = feed;
                            cx.notify();
                        }
                    }))
            }),
        ))
        .child(
            div().flex().gap(px(6.0))
                .child(button("stock-irregular", "Irregular cut", panel.profile.irregular)
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(panel) = &mut view.stock {
                            panel.profile.irregular = !panel.profile.irregular;
                            cx.notify();
                        }
                    })))
                .child(button("stock-preprinted", "Preprinted", panel.profile.preprinted)
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(panel) = &mut view.stock {
                            panel.profile.preprinted = !panel.profile.preprinted;
                            cx.notify();
                        }
                    }))),
        )
        .child(div().text_size(px(11.0)).text_color(rgb(MUTED)).child(
            "The origin and signed offset move the artwork together. Configure the printer sensor separately.",
        ))
        .child(primary("stock-apply", "Apply stock").on_click(cx.listener(|view, _, _, cx| {
            view.apply_stock(cx);
        })))
}
