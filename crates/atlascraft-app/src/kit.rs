//! Small pieces the panels share, so that they look alike: colours from the theme, cards,
//! section titles and empty states.

use craft::behavior::IconId;
use craft::theme::ColorToken;
use craft::theme::variant::Tone;
use craft::ui::contract::Show as _;
use craft::ui::display::{Shade, Text};
use craft::ui::notices::{Notice, NoticeAction, NoticeIcon, NoticeLayout};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Env;
use craft::ui::style::TypeRole;
use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Ui};

/// Corner radius of cards and bubbles.
pub const CARD_RADIUS: u8 = 10;

/// The colour of `token` in the theme in use.
pub fn token(ui: &Ui, token: ColorToken) -> Color32 {
    let [r, g, b, a] = Env::of(ui).tokens.tokens().color(token).0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// A rounded surface around `add`, in the raised colour of the theme with a hairline edge.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    tinted_card(ui, ColorToken::SurfaceRaised, add)
}

/// A rounded panel that floats over the map, with a shadow, around `add`.
pub fn floating<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(token(ui, ColorToken::SurfaceRaised))
        .stroke(Stroke::new(1.0, token(ui, ColorToken::LineDivider)))
        .corner_radius(CornerRadius::same(CARD_RADIUS + 2))
        .inner_margin(Margin::same(6))
        .shadow(egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(90),
        })
        .show(ui, add)
        .inner
}

/// A rounded surface of `fill` around `add`.
pub fn tinted_card<R>(ui: &mut Ui, fill: ColorToken, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(token(ui, fill))
        .stroke(Stroke::new(1.0, token(ui, ColorToken::LineDivider)))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A row one control high, laid out from the end: what `add` shows first sits at the end, and
/// a control that fills the width takes the rest.
pub fn end_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, add).inner
}

/// A small muted title over a group of settings.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    Text::new(title.to_owned())
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);
}

/// Secondary text that wraps.
pub fn hint(ui: &mut Ui, text: &str) {
    Text::new(text.to_owned())
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);
}

/// A centred icon, title and message for a panel with nothing to show yet, with an optional
/// button. Returns true when the button was pressed.
pub fn empty_state(
    ui: &mut Ui,
    icon: &'static str,
    title: &str,
    message: &str,
    action: Option<&str>,
) -> bool {
    let mut notice = Notice::new(Tone::Neutral, message.to_owned())
        .layout(NoticeLayout::Centred)
        .title(title.to_owned())
        .icon(NoticeIcon::Custom(IconSpec::svg(IconId::new(icon))));
    if let Some(action) = action {
        notice = notice.action(NoticeAction::new(action.to_owned()));
    }
    notice.show(ui).action.is_some()
}

/// A message in a tone on a card, with an optional button. Returns true when the button was
/// pressed.
pub fn notice(ui: &mut Ui, tone: Tone, message: &str, action: Option<&str>) -> bool {
    let mut notice = Notice::new(tone, message.to_owned())
        .layout(NoticeLayout::Card)
        .button_actions();
    if let Some(action) = action {
        notice = notice.action(NoticeAction::new(action.to_owned()));
    }
    notice.show(ui).action.is_some()
}

/// What a round button at the end of a text box shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// An arrow up, on the accent: sends.
    Send,
    /// A square: stops what runs.
    Stop,
}

/// A round button that sends or stops, as at the end of a message box. Returns whether it was
/// clicked.
pub fn round_button(ui: &mut Ui, glyph: Glyph, enabled: bool, label: &str) -> bool {
    let side = 30.0;
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(side, side), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    let (fill, ink) = match glyph {
        _ if !enabled => (
            token(ui, ColorToken::LineDivider),
            token(ui, ColorToken::TextDisabled),
        ),
        Glyph::Send if hovered => (
            token(ui, ColorToken::AccentHover),
            token(ui, ColorToken::TextOnAccent),
        ),
        Glyph::Send => (
            token(ui, ColorToken::AccentSolid),
            token(ui, ColorToken::TextOnAccent),
        ),
        Glyph::Stop if hovered => (
            token(ui, ColorToken::StateHover),
            token(ui, ColorToken::TextNormal),
        ),
        Glyph::Stop => (
            token(ui, ColorToken::SurfaceSunken),
            token(ui, ColorToken::TextNormal),
        ),
    };
    let painter = ui.painter();
    let centre = rect.center();
    painter.circle_filled(centre, side * 0.5, fill);
    match glyph {
        Glyph::Send => {
            let stroke = Stroke::new(2.0, ink);
            let tip = centre - egui::vec2(0.0, 6.0);
            painter.line_segment([centre + egui::vec2(0.0, 6.0), tip], stroke);
            painter.line_segment([tip, tip + egui::vec2(-5.0, 5.0)], stroke);
            painter.line_segment([tip, tip + egui::vec2(5.0, 5.0)], stroke);
        }
        Glyph::Stop => {
            let edge = Stroke::new(1.0, token(ui, ColorToken::LineBorder));
            painter.circle_stroke(centre, side * 0.5 - 0.5, edge);
            let square = egui::Rect::from_center_size(centre, egui::vec2(10.0, 10.0));
            painter.rect_filled(square, 2.0, ink);
        }
    }
    let response = response.on_hover_text(label);
    if enabled {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    } else {
        false
    }
}
