use serde::Deserialize;
use slint::{ComponentHandle, Model};

use super::Config;
use crate::locale::Locale;
use crate::ui::{ClipboardWindow, Theme, loc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct General {
    pub language: Locale,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    pub background: Color,
    pub surface: Color,
    pub text: Color,
    pub muted: Color,
    pub border: Color,
    pub selected: Color,
    pub accent: Color,
    pub icon: Color,
    pub pin_active: Color,
    pub pin_needle: Color,
    pub image_background: Color,
    pub overlay: Color,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "String")]
pub struct Color(pub slint::Color);

impl TryFrom<String> for Color {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        const ERROR: &str = "expected a color in #RRGGBB or #RRGGBBAA format";
        
        let hex = value.strip_prefix('#').ok_or(ERROR)?;
        if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ERROR);
        }
        
        let parsed = u32::from_str_radix(hex, 16).map_err(|_| ERROR)?;
        let argb = if hex.len() == 6 {
            0xff00_0000 | parsed
        } else {
            parsed.rotate_right(8)
        };
        
        Ok(Self(slint::Color::from_argb_encoded(argb)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fonts {
    pub mono: String,
    pub label_size: u16,
    pub caption_size: u16,
    pub preview_size: u16,
    pub preview_line_height: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub width: i32,
    pub height: i32,
    pub history_share: u8,
    pub min_width: i32,
    pub max_width: i32,
    pub min_height: i32,
    pub max_height: i32,
    pub stacked_at_width: u16,
    pub hide_time_at_width: u16,
    pub stacked_history_share: u8,
    pub min_history_share: u8,
    pub max_history_share: u8,
    pub panel_resize_step: u8,
    pub window_resize_step: u16,
    pub zoom_wheel_step: u16,
    pub zoom_step_factor: f32,
    pub zoom_max_steps: u8,
    pub zoom_out_limit: f32,
    pub zoom_in_limit: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub panel_padding: u16,
    pub panel_padding_right: u16,
    pub panel_padding_bottom: u16,
    pub panel_gap: u16,
    pub toolbar_height: u16,
    pub toolbar_gap: u16,
    pub content_gap: u16,
    pub search_padding: u16,
    pub search_icon_size: u16,
    pub search_icon_gap: u16,
    pub recent_padding: u16,
    pub pin_size: u16,
    pub item_height: u16,
    pub row_gap: u16,
    pub grip_width: u16,
    pub scrollbar_gutter: u16,
    pub scrollbar_vertical_padding: u16,
    pub scrollbar_thumb_vertical_padding: u16,
    pub drag_threshold: u16,
    pub drag_edge: u16,
    pub drag_scroll_step: u16,
    pub corner: u16,
    pub row_corner: u16,
    pub icon_corner: u16,
    pub recent_height: u16,
    pub resize_border_width: u16,
    pub stacked_gap: u16,
    pub preview_padding: u16,
    pub preview_compact_at_width: u16,
    pub confirmation_width: u16,
    pub resize_handle_length: u16,
}

pub(super) fn validate(config: &Config) -> Result<(), &'static str> {
    if config.window.width <= 0 || config.window.height <= 0 {
        return Err("Window.width and Window.height must be positive");
    }
    let window = &config.window;
    if window.min_width <= 0
        || window.min_height <= 0
        || (window.max_width != 0 && window.max_width < window.min_width)
        || (window.max_height != 0 && window.max_height < window.min_height)
    {
        return Err("Window limits must be positive and ordered, or 0 for no maximum");
    }
    if !(1..100).contains(&window.min_history_share)
        || !(window.min_history_share..100).contains(&window.max_history_share)
        || !(window.min_history_share..=window.max_history_share).contains(&window.history_share)
        || !(1..100).contains(&window.stacked_history_share)
        || !(1..100).contains(&window.panel_resize_step)
        || window.window_resize_step == 0
    {
        return Err("Window history shares and resize steps are out of range");
    }
    
    if window.zoom_wheel_step == 0
        || window.zoom_max_steps == 0
        || [
            window.zoom_step_factor,
            window.zoom_in_limit,
            window.zoom_out_limit,
        ]
        .iter()
        .any(|factor| !factor.is_finite() || *factor < 1.0)
    {
        return Err(
            "Window zoom steps must be positive and zoom factors must be finite and at least 1",
        );
    }
    
    if [
        config.fonts.label_size,
        config.fonts.caption_size,
        config.fonts.preview_size,
    ]
    .contains(&0)
    {
        return Err("Font sizes must be positive");
    }
    if !config.fonts.preview_line_height.is_finite() || config.fonts.preview_line_height <= 0.0 {
        return Err("Fonts.preview_line_height must be positive and finite");
    }
    
    if config.layout.item_height <= config.layout.row_gap {
        return Err("Layout.item_height must exceed Layout.row_gap");
    }
    
    Ok(())
}

pub(crate) fn apply_config(window: &ClipboardWindow, config: &Config) {
    apply_locale(window, config.general.language);
    apply_theme(window, config);
    apply_window(window, config);
}

fn apply_locale(window: &ClipboardWindow, locale: Locale) {
    let loc = window.global::<loc>();
    loc.on_get_string(move |key| locale.get_string(key.as_str()).into());
    loc.on_get_string_with_args(move |key, args| {
        let values = args
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string().into()));
        locale.get_string_with_args(key.as_str(), values).into()
    });
}

fn apply_theme(window: &ClipboardWindow, config: &Config) {
    let theme = window.global::<Theme>();
    let palette = &config.palette;
    theme.set_background(palette.background.0.into());
    theme.set_surface(palette.surface.0.into());
    theme.set_text(palette.text.0.into());
    theme.set_muted(palette.muted.0.into());
    theme.set_border(palette.border.0.into());
    theme.set_selected(palette.selected.0.into());
    theme.set_accent(palette.accent.0.into());
    theme.set_icon(palette.icon.0.into());
    theme.set_pin_active(palette.pin_active.0.into());
    theme.set_pin_needle(palette.pin_needle.0.into());
    theme.set_image_background(palette.image_background.0.into());
    theme.set_overlay(palette.overlay.0.into());

    let fonts = &config.fonts;
    theme.set_mono(fonts.mono.as_str().into());
    theme.set_label_size(fonts.label_size.into());
    theme.set_caption_size(fonts.caption_size.into());
    theme.set_preview_size(fonts.preview_size.into());
    theme.set_preview_line_height(fonts.preview_line_height);

    let layout = &config.layout;
    theme.set_panel_padding(layout.panel_padding.into());
    theme.set_panel_padding_right(layout.panel_padding_right.into());
    theme.set_panel_padding_bottom(layout.panel_padding_bottom.into());
    theme.set_panel_gap(layout.panel_gap.into());
    theme.set_toolbar_height(layout.toolbar_height.into());
    theme.set_toolbar_gap(layout.toolbar_gap.into());
    theme.set_content_gap(layout.content_gap.into());
    theme.set_search_padding(layout.search_padding.into());
    theme.set_search_icon_size(layout.search_icon_size.into());
    theme.set_search_icon_gap(layout.search_icon_gap.into());
    theme.set_recent_padding(layout.recent_padding.into());
    theme.set_pin_size(layout.pin_size.into());
    theme.set_item_height(layout.item_height.into());
    theme.set_row_gap(layout.row_gap.into());
    theme.set_grip_width(layout.grip_width.into());
    theme.set_scrollbar_gutter(layout.scrollbar_gutter.into());
    theme.set_scrollbar_vertical_padding(layout.scrollbar_vertical_padding.into());
    theme.set_scrollbar_thumb_vertical_padding(layout.scrollbar_thumb_vertical_padding.into());
    theme.set_drag_threshold(layout.drag_threshold.into());
    theme.set_drag_edge(layout.drag_edge.into());
    theme.set_drag_scroll_step(layout.drag_scroll_step.into());
    theme.set_corner(layout.corner.into());
    theme.set_row_corner(layout.row_corner.into());
    theme.set_icon_corner(layout.icon_corner.into());
    theme.set_recent_height(layout.recent_height.into());
    theme.set_resize_border_width(layout.resize_border_width.into());
    theme.set_stacked_gap(layout.stacked_gap.into());
    theme.set_preview_padding(layout.preview_padding.into());
    theme.set_preview_compact_at_width(layout.preview_compact_at_width.into());
    theme.set_confirmation_width(layout.confirmation_width.into());
    theme.set_resize_handle_length(layout.resize_handle_length.into());
    theme.set_drag_interval(config.dev.drag_interval_ms.into());
}

fn apply_window(window: &ClipboardWindow, config: &Config) {
    const PERCENT_PER_UNIT: f32 = 100.0;

    window.set_initial_width(config.window.width);
    window.set_initial_height(config.window.height);
    window.set_initial_history_share(f32::from(config.window.history_share) / PERCENT_PER_UNIT);
    window.set_configured_min_width(config.window.min_width);
    window.set_configured_max_width(config.window.max_width);
    window.set_configured_min_height(config.window.min_height);
    window.set_configured_max_height(config.window.max_height);
    window.set_stacked_at_width(config.window.stacked_at_width.into());
    window.set_hide_time_at_width(config.window.hide_time_at_width.into());
    window.set_stacked_history_share(f32::from(config.window.stacked_history_share) / PERCENT_PER_UNIT);
    window.set_min_history_share(f32::from(config.window.min_history_share) / PERCENT_PER_UNIT);
    window.set_max_history_share(f32::from(config.window.max_history_share) / PERCENT_PER_UNIT);
    window.set_panel_resize_step(f32::from(config.window.panel_resize_step) / PERCENT_PER_UNIT);
    window.set_window_resize_step(config.window.window_resize_step.into());
    window.set_zoom_wheel_step(config.window.zoom_wheel_step.into());
    window.set_zoom_step_factor(config.window.zoom_step_factor);
    window.set_zoom_max_steps(config.window.zoom_max_steps.into());
    window.set_zoom_out_limit(config.window.zoom_out_limit);
    window.set_zoom_in_limit(config.window.zoom_in_limit);
    window.set_summary_chars(config.dev.summary_chars.into());
}
