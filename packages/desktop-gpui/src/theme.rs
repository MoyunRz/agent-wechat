#![cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
//! Desktop tokens aligned with the shipped `wechat-ui` design.
//!
//! The GPUI Kit components read `Theme` (gpui-component) colors; this module
//! maps the web app's CSS variables from `wechat-ui/src/styles/base.css` onto
//! that theme and exposes the few shell colors the chat view paints directly
//! (rail background, chat pane backdrop, composer surface, bubble fills).
//!
//! Appearance settings (dark/light mode, accent theme, custom bubble colours
//! and bubble font size) live in [`crate::ui_settings`] and are pushed here by
//! [`apply_settings`] when the user changes them.

use crate::ui_settings::{UiSettings, mix_hex, readable_text_color};
use gpui_kit::component::theme::{Theme, ThemeColor, ThemeMode};
use gpui_kit::{App, Background, Hsla, Rgba, hsla, linear_color_stop, linear_gradient, px};
use std::sync::RwLock;

// ---- dark palette -----------------------------------------------------------

// Native WeChat dark palette: charcoal navigation, neutral list, and a darker
// conversation canvas. The shell stays neutral; the selected navigation item
// uses WeChat green independently from the configurable message accent.
const BG: u32 = 0x1e1e1f;
const PANEL: u32 = 0x2f2f30;
const PANEL_ELEVATED: u32 = 0x353536;
const PANEL_SOFT: u32 = 0x3a3a3b;
const PANEL_HOVER: u32 = 0x3b3b3d;
const RAIL_BG: u32 = 0x24272e;
// Shared by the title bar and the account strip.
const TITLEBAR_BG: u32 = 0x27282c;
const SEARCH_BG: u32 = 0x3a3a3b;
const SELECTED_BG: u32 = 0x3a3a3b;
const COMPOSER_BG: u32 = 0x252526;
const TEXT: u32 = 0xe6e6e6;
const TEXT_SOFT: u32 = 0xc8c8c8;
const MUTED: u32 = 0x9b9b9b;
const MUTED_SOFT: u32 = 0x737373;
const BUBBLE_IN: u32 = 0x2c2c2d;
const BUBBLE_IN_TOP: u32 = 0x303031;
const VOICE_IN_TOP: u32 = 0x333334;
const VOICE_IN_BOTTOM: u32 = 0x2f2f30;
const VOICE_IN_HOVER_TOP: u32 = 0x3c3c3e;
const VOICE_IN_HOVER_BOTTOM: u32 = 0x38383a;
const VOICE_CARD_DARK: u32 = 0x2a2a2b;
const BORDER_RGB: u32 = 0xffffff;
const BORDER_ALPHA: f32 = 0.065;
const BORDER_STRONG_ALPHA: f32 = 0.13;

// ---- light palette (wechat-ui `:root.theme-light`) -------------------------

const LIGHT_BG: u32 = 0xf5f5f5;
const LIGHT_PANEL: u32 = 0xf0f0f0;
const LIGHT_PANEL_ELEVATED: u32 = 0xffffff;
const LIGHT_PANEL_SOFT: u32 = 0xe9e9e9;
const LIGHT_PANEL_HOVER: u32 = 0xe5e5e5;
const LIGHT_RAIL_BG: u32 = 0xececec;
const LIGHT_TITLEBAR_BG: u32 = 0xe6e6e6;
const LIGHT_SEARCH_BG: u32 = 0xe2e2e2;
const LIGHT_SELECTED_BG: u32 = 0xdedede;
const LIGHT_COMPOSER_BG: u32 = 0xffffff;
const LIGHT_TEXT: u32 = 0x191919;
const LIGHT_TEXT_SOFT: u32 = 0x393939;
const LIGHT_MUTED: u32 = 0x737373;
const LIGHT_MUTED_SOFT: u32 = 0xa0a0a0;
const LIGHT_BUBBLE_IN: u32 = 0xffffff;
const LIGHT_BUBBLE_IN_BOTTOM: u32 = 0xfbfcfe;
const LIGHT_BORDER_RGB: u32 = 0x000000;
const LIGHT_BORDER_ALPHA: f32 = 0.07;
const LIGHT_BORDER_STRONG_ALPHA: f32 = 0.13;

/// WeChat's native navigation highlight. It is intentionally separate from
/// the configurable bubble/action accent.
pub const WECHAT_GREEN: u32 = 0x07c160;
/// Selected conversation row in WeChat's dark list, sampled from the native
/// client so the green sits slightly deeper than the action accent.
const WECHAT_LIST_SELECTED_GREEN: u32 = 0x0da869;

const SUCCESS: u32 = 0x34d399;
const SUCCESS_TEXT: u32 = 0x86efac;
const SUCCESS_TEXT_LIGHT: u32 = 0x15803d;
const WARNING: u32 = 0xfbbf24;
const WARNING_TEXT: u32 = 0xfde68a;
const WARNING_TEXT_LIGHT: u32 = 0xb45309;
const DANGER: u32 = 0xf87171;
const DANGER_TEXT: u32 = 0xfecaca;
const DANGER_TEXT_LIGHT: u32 = 0xb91c1c;
/// Danger text on a saturated bubble fill, where the regular light danger
/// tone does not stay readable.
const DEFAULT_ACCENT: u32 = 0x07c160;
const DEFAULT_ACCENT_STRONG: u32 = 0x06ad56;

/// The active appearance state derived from [`UiSettings`]. Only the fields
/// that vary with user settings live here; fixed palette tokens are chosen by
/// `light` from the constants above.
#[derive(Clone, Copy, Debug)]
struct ThemeState {
    light: bool,
    accent: u32,
    accent_strong: u32,
    bubble_in_color: Option<u32>,
    bubble_out_color: Option<u32>,
    bubble_font_size: f32,
}

impl Default for ThemeState {
    fn default() -> Self {
        Self {
            light: false,
            accent: DEFAULT_ACCENT,
            accent_strong: DEFAULT_ACCENT_STRONG,
            bubble_in_color: None,
            bubble_out_color: None,
            bubble_font_size: crate::ui_settings::DEFAULT_BUBBLE_FONT_SIZE,
        }
    }
}

static STATE: RwLock<ThemeState> = RwLock::new(ThemeState {
    light: false,
    accent: DEFAULT_ACCENT,
    accent_strong: DEFAULT_ACCENT_STRONG,
    bubble_in_color: None,
    bubble_out_color: None,
    bubble_font_size: crate::ui_settings::DEFAULT_BUBBLE_FONT_SIZE,
});

fn state() -> ThemeState {
    STATE.read().map(|guard| *guard).unwrap_or_default()
}

fn update_state(settings: &UiSettings) {
    let theme = settings.theme();
    let next = ThemeState {
        light: settings.is_light(),
        accent: theme.accent,
        accent_strong: theme.accent_strong,
        bubble_in_color: settings.bubble_in_rgb(),
        bubble_out_color: settings.bubble_out_rgb(),
        bubble_font_size: settings.bubble_font_size,
    };
    if let Ok(mut guard) = STATE.write() {
        *guard = next;
    }
}

/// Translucent version of a `0xRRGGBB` color.
pub fn with_alpha(rgb: u32, alpha: f32) -> Hsla {
    Hsla::from(Rgba {
        r: ((rgb >> 16) & 0xff) as f32 / 255.,
        g: ((rgb >> 8) & 0xff) as f32 / 255.,
        b: (rgb & 0xff) as f32 / 255.,
        a: alpha,
    })
}

pub fn color(rgb: u32) -> Hsla {
    with_alpha(rgb, 1.)
}

fn rgba_color(rgb: u32, alpha: f32) -> Hsla {
    with_alpha(rgb, alpha)
}

/// Builds the gpui-component theme colors from the active palette.
pub fn theme_colors() -> ThemeColor {
    let state = state();
    let light = state.light;
    let (bg, panel, panel_elevated, panel_soft, panel_hover, rail_bg) = if light {
        (
            LIGHT_BG,
            LIGHT_PANEL,
            LIGHT_PANEL_ELEVATED,
            LIGHT_PANEL_SOFT,
            LIGHT_PANEL_HOVER,
            LIGHT_RAIL_BG,
        )
    } else {
        (BG, PANEL, PANEL_ELEVATED, PANEL_SOFT, PANEL_HOVER, RAIL_BG)
    };
    let (text, text_soft, muted) = if light {
        (LIGHT_TEXT, LIGHT_TEXT_SOFT, LIGHT_MUTED)
    } else {
        (TEXT, TEXT_SOFT, MUTED)
    };
    let border_rgb = if light { LIGHT_BORDER_RGB } else { BORDER_RGB };
    let (success_text, warning_text, danger_text) = if light {
        (SUCCESS_TEXT_LIGHT, WARNING_TEXT_LIGHT, DANGER_TEXT_LIGHT)
    } else {
        (SUCCESS_TEXT, WARNING_TEXT, DANGER_TEXT)
    };
    let accent = state.accent;
    let accent_strong = state.accent_strong;
    let accent_soft = with_alpha(accent, 0.16);
    let border = with_alpha(
        border_rgb,
        if light {
            LIGHT_BORDER_ALPHA
        } else {
            BORDER_ALPHA
        },
    );
    let border_strong = with_alpha(
        border_rgb,
        if light {
            LIGHT_BORDER_STRONG_ALPHA
        } else {
            BORDER_STRONG_ALPHA
        },
    );

    let mut colors = if light {
        *ThemeColor::light()
    } else {
        *ThemeColor::dark()
    };
    colors.background = color(bg);
    colors.foreground = color(text);
    colors.border = border;
    colors.input = border_strong;
    colors.ring = color(accent);
    colors.accent = color(panel_hover);
    colors.accent_foreground = color(text);
    colors.muted = color(panel_soft);
    colors.muted_foreground = color(muted);
    colors.secondary = color(panel);
    colors.secondary_foreground = color(text_soft);
    colors.secondary_hover = color(panel_hover);
    colors.secondary_active = color(panel_elevated);
    colors.primary = color(accent);
    colors.primary_foreground = color(0xffffff);
    colors.primary_hover = color(accent_strong);
    colors.primary_active = color(accent_strong);
    colors.button = color(panel_soft);
    colors.button_hover = color(panel_hover);
    colors.button_active = color(panel_elevated);
    colors.button_foreground = color(text_soft);
    colors.button_primary = color(accent);
    colors.button_primary_hover = color(accent_strong);
    colors.button_primary_active = color(accent_strong);
    colors.button_primary_foreground = color(0xffffff);
    colors.button_secondary = color(panel);
    colors.button_secondary_hover = color(panel_hover);
    colors.button_secondary_active = color(panel_elevated);
    colors.button_secondary_foreground = color(text_soft);
    colors.button_danger = color(DANGER);
    colors.button_danger_hover = color(0xef4444);
    colors.button_danger_active = color(0xdc2626);
    colors.button_danger_foreground = color(0xffffff);
    colors.button_success = color(SUCCESS);
    colors.button_success_foreground = color(0x052e16);
    colors.button_warning = color(WARNING);
    colors.button_warning_foreground = color(0x422006);
    colors.danger = color(DANGER);
    colors.danger_foreground = color(danger_text);
    colors.danger_hover = color(0xef4444);
    colors.danger_active = color(0xdc2626);
    colors.success = color(SUCCESS);
    colors.success_foreground = color(success_text);
    colors.warning = color(WARNING);
    colors.warning_foreground = color(warning_text);
    colors.red = color(DANGER);
    colors.green = color(SUCCESS);
    colors.blue = color(accent);
    colors.yellow = color(WARNING);
    colors.cyan = color(0x38bdf8);
    colors.magenta = color(0xe879f9);
    colors.group_box = color(panel);
    colors.group_box_foreground = color(text);
    colors.description_list_label = color(panel_soft);
    colors.description_list_label_foreground = color(muted);
    colors.skeleton = color(panel_soft);
    colors.switch = if light {
        color(0xcbd5e1)
    } else {
        color(0x303b4c)
    };
    colors.switch_thumb = color(0xffffff);
    colors.tab = color(panel);
    colors.tab_active = color(panel_soft);
    colors.tab_active_foreground = color(text);
    colors.tab_foreground = color(muted);
    colors.tab_bar = color(panel);
    colors.tab_bar_segmented = color(panel);
    colors.table = color(panel);
    colors.table_head = color(panel);
    colors.table_head_foreground = color(muted);
    colors.table_even = color(panel);
    colors.table_hover = color(panel_hover);
    colors.table_active = color(panel_soft);
    colors.table_active_border = color(accent);
    colors.table_row_border = border;
    colors.table_foot = color(panel);
    colors.table_foot_foreground = color(text_soft);
    colors.sidebar = color(rail_bg);
    colors.sidebar_foreground = color(muted);
    colors.sidebar_border = border;
    colors.sidebar_accent = accent_soft;
    colors.sidebar_accent_foreground = color(accent);
    colors.sidebar_primary = color(accent);
    colors.sidebar_primary_foreground = color(0xffffff);
    colors.list = color(panel);
    colors.list_hover = color(panel_hover);
    colors.list_active = color(panel_soft);
    colors.list_active_border = color(accent);
    colors.list_even = color(panel);
    colors.list_head = color(panel);
    colors.list_highlight_foreground = color(accent);
    colors.popover = color(panel);
    colors.popover_foreground = color(text);
    colors.overlay = with_alpha(0x000000, if light { 0.35 } else { 0.55 });
    colors.title_bar = color(bg);
    colors.title_bar_border = border;
    colors.status_bar = color(bg);
    colors.status_bar_border = border;
    colors.selection = accent_soft;
    colors.slider_bar = color(accent);
    colors.slider_thumb = color(0xffffff);
    colors.link = color(accent);
    colors.link_hover = color(accent_strong);
    colors.link_active = color(accent_strong);
    colors.caret = color(accent);
    colors.scrollbar = color(bg);
    colors.scrollbar_thumb = with_alpha(border_rgb, 0.25);
    colors.scrollbar_thumb_hover = with_alpha(border_rgb, 0.42);
    colors
}

/// Installs the saved appearance settings on the GPUI Kit theme. Call after
/// `gpui_kit::init(cx)` so the component theme is registered.
pub fn install(cx: &mut App) {
    let settings = crate::ui_settings::load();
    apply_settings(&settings, cx);
}

/// Applies appearance settings to the global palette and the GPUI Kit theme.
/// Mode switching reloads the registered mode theme, so the palette is edited
/// in a second `Theme::update`.
pub fn apply_settings(settings: &UiSettings, cx: &mut App) {
    update_state(settings);
    let mode = if settings.is_light() {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.colors = theme_colors();
        theme.radius = px(10.);
        theme.radius_lg = px(14.);
        theme.font_size = px(14.);
    });
}

// ---- palette colors the view paints directly ------------------------------
// Some tokens are only referenced by the chat view behind `chat-slice`.

/// Updates the palette state without reloading the GPUI Kit theme. Used for
/// bubble-only changes (custom colours, font size): message bubbles read these
/// values at render time, so a window redraw is enough.
pub fn sync_state(settings: &UiSettings) {
    update_state(settings);
}

fn dark_or_light(dark: u32, light: u32) -> u32 {
    if state().light { light } else { dark }
}

/// Whether the active palette is the light theme.
pub fn is_light() -> bool {
    state().light
}

pub fn background() -> Hsla {
    color(dark_or_light(BG, LIGHT_BG))
}

pub fn panel() -> Hsla {
    color(dark_or_light(PANEL, LIGHT_PANEL))
}

pub fn panel_elevated() -> Hsla {
    color(dark_or_light(PANEL_ELEVATED, LIGHT_PANEL_ELEVATED))
}

pub fn panel_soft() -> Hsla {
    color(dark_or_light(PANEL_SOFT, LIGHT_PANEL_SOFT))
}

pub fn panel_hover() -> Hsla {
    color(dark_or_light(PANEL_HOVER, LIGHT_PANEL_HOVER))
}

pub fn panel_glass() -> Hsla {
    if state().light {
        with_alpha(LIGHT_PANEL, 0.86)
    } else {
        with_alpha(PANEL, 0.82)
    }
}

pub fn rail_background() -> Hsla {
    color(dark_or_light(RAIL_BG, LIGHT_RAIL_BG))
}

pub fn titlebar_background() -> Hsla {
    color(dark_or_light(TITLEBAR_BG, LIGHT_TITLEBAR_BG))
}

pub fn search_background() -> Hsla {
    color(dark_or_light(SEARCH_BG, LIGHT_SEARCH_BG))
}

pub fn selected_background() -> Hsla {
    color(dark_or_light(SELECTED_BG, LIGHT_SELECTED_BG))
}

pub fn composer_background() -> Hsla {
    color(dark_or_light(COMPOSER_BG, LIGHT_COMPOSER_BG))
}

pub fn rail_selected() -> Hsla {
    color(WECHAT_GREEN)
}

pub fn rail_muted() -> Hsla {
    if state().light {
        color(0x666666)
    } else {
        color(0x8c8c90)
    }
}

pub fn rail_hover() -> Hsla {
    if state().light {
        with_alpha(0x000000, 0.055)
    } else {
        with_alpha(0xffffff, 0.065)
    }
}

pub fn empty_watermark() -> Hsla {
    if state().light {
        with_alpha(0x000000, 0.075)
    } else {
        with_alpha(0xffffff, 0.08)
    }
}

/// Outermost account shelf, sharing the title bar surface.
pub fn account_strip_background() -> Hsla {
    titlebar_background()
}

pub fn text() -> Hsla {
    color(dark_or_light(TEXT, LIGHT_TEXT))
}

pub fn text_soft() -> Hsla {
    color(dark_or_light(TEXT_SOFT, LIGHT_TEXT_SOFT))
}

pub fn muted() -> Hsla {
    color(dark_or_light(MUTED, LIGHT_MUTED))
}

pub fn muted_soft() -> Hsla {
    color(dark_or_light(MUTED_SOFT, LIGHT_MUTED_SOFT))
}

pub fn accent() -> Hsla {
    color(state().accent)
}

pub fn accent_soft() -> Hsla {
    with_alpha(state().accent, 0.16)
}

pub fn accent_faint() -> Hsla {
    with_alpha(state().accent, 0.06)
}

/// Accent-tinted border, used on selected rows and focused cards.
pub fn accent_alpha(alpha: f32) -> Hsla {
    with_alpha(state().accent, alpha)
}

pub fn border() -> Hsla {
    if state().light {
        with_alpha(LIGHT_BORDER_RGB, LIGHT_BORDER_ALPHA)
    } else {
        with_alpha(BORDER_RGB, BORDER_ALPHA)
    }
}

pub fn border_strong() -> Hsla {
    if state().light {
        with_alpha(LIGHT_BORDER_RGB, LIGHT_BORDER_STRONG_ALPHA)
    } else {
        with_alpha(BORDER_RGB, BORDER_STRONG_ALPHA)
    }
}

pub fn success() -> Hsla {
    color(SUCCESS)
}

pub fn success_text() -> Hsla {
    color(dark_or_light(SUCCESS_TEXT, SUCCESS_TEXT_LIGHT))
}

pub fn warning() -> Hsla {
    color(WARNING)
}

pub fn warning_text() -> Hsla {
    color(dark_or_light(WARNING_TEXT, WARNING_TEXT_LIGHT))
}

pub fn danger() -> Hsla {
    color(DANGER)
}

pub fn danger_text() -> Hsla {
    color(dark_or_light(DANGER_TEXT, DANGER_TEXT_LIGHT))
}

/// Effective solid color of the incoming bubble (custom colour or theme default).
pub fn bubble_in_base() -> u32 {
    let state = state();
    if let Some(custom) = state.bubble_in_color {
        return custom;
    }
    if state.light {
        LIGHT_BUBBLE_IN
    } else {
        BUBBLE_IN
    }
}

/// Effective start colour of the outgoing bubble (custom colour or accent).
pub fn bubble_out_start() -> u32 {
    state().bubble_out_color.unwrap_or_else(|| state().accent)
}

/// Inbound message bubble fill (the web app's `--bubble-in-bg` gradient).
pub fn bubble_in() -> Background {
    let state = state();
    let base = bubble_in_base();
    let top = if state.bubble_in_color.is_some() {
        mix_hex(base, 0xffffff, 0.05)
    } else if state.light {
        LIGHT_BUBBLE_IN
    } else {
        BUBBLE_IN_TOP
    };
    let bottom = if state.bubble_in_color.is_none() && state.light {
        LIGHT_BUBBLE_IN_BOTTOM
    } else {
        base
    };
    linear_gradient(
        180.,
        linear_color_stop(color(top), 0.),
        linear_color_stop(color(bottom), 1.),
    )
}

/// Outbound message bubble fill (the web app's `--bubble-out` gradient).
pub fn bubble_out() -> Background {
    let start = bubble_out_start();
    let end = mix_hex(start, 0x000000, 0.12);
    linear_gradient(
        135.,
        linear_color_stop(color(start), 0.),
        linear_color_stop(color(end), 1.),
    )
}

/// Compact voice-message bar fill. Incoming notes use a neutral muted surface
/// like the reference chat bubble; outgoing notes follow the chosen theme.
pub fn voice_bar(outgoing: bool) -> Background {
    if outgoing {
        return bubble_out();
    }
    if state().light {
        linear_gradient(
            180.,
            linear_color_stop(color(0xffffff), 0.),
            linear_color_stop(color(0xf4f6f9), 1.),
        )
    } else {
        linear_gradient(
            180.,
            linear_color_stop(color(VOICE_IN_TOP), 0.),
            linear_color_stop(color(VOICE_IN_BOTTOM), 1.),
        )
    }
}

pub fn voice_bar_hover(outgoing: bool) -> Background {
    if outgoing {
        let start = bubble_out_start();
        let end = mix_hex(start, 0xffffff, 0.08);
        linear_gradient(
            135.,
            linear_color_stop(color(start), 0.),
            linear_color_stop(color(end), 1.),
        )
    } else if state().light {
        linear_gradient(
            180.,
            linear_color_stop(color(0xf8fafc), 0.),
            linear_color_stop(color(0xeef2f7), 1.),
        )
    } else {
        linear_gradient(
            180.,
            linear_color_stop(color(VOICE_IN_HOVER_TOP), 0.),
            linear_color_stop(color(VOICE_IN_HOVER_BOTTOM), 1.),
        )
    }
}

pub fn voice_bar_border(outgoing: bool) -> Hsla {
    if outgoing {
        rgba_color(readable_text_color(bubble_out_start()), 0.16)
    } else if state().light {
        border()
    } else {
        with_alpha(0xffffff, 0.07)
    }
}

/// Separate card below a bubble or voice bar for transcript, translation and status.
pub fn voice_card() -> Hsla {
    if state().light {
        color(0xffffff)
    } else {
        color(VOICE_CARD_DARK)
    }
}

pub fn voice_card_border() -> Hsla {
    if state().light {
        border()
    } else {
        with_alpha(0xffffff, 0.07)
    }
}

pub fn voice_card_text() -> Hsla {
    text()
}

pub fn voice_card_muted() -> Hsla {
    muted()
}

pub fn voice_card_danger() -> Hsla {
    danger_text()
}

/// Chat column backdrop: the page background with a faint top tint.
pub fn chat_backdrop() -> Background {
    background().into()
}

/// Selected conversation row: the flat neutral highlight used by native
/// WeChat instead of the web client's blue gradient.
pub fn thread_active() -> Background {
    selected_background().into()
}

/// Selected conversation row in the chat directory. Dark mode matches
/// WeChat's solid green selection; light mode uses a softer green tint.
pub fn list_selected() -> Background {
    if state().light {
        with_alpha(WECHAT_GREEN, 0.16).into()
    } else {
        color(WECHAT_LIST_SELECTED_GREEN).into()
    }
}

/// Solid companion for badges drawn on top of a selected list row.
pub fn list_selected_solid() -> Hsla {
    if state().light {
        color(LIGHT_SELECTED_BG)
    } else {
        color(WECHAT_LIST_SELECTED_GREEN)
    }
}

pub fn list_selected_foreground() -> Hsla {
    if state().light { text() } else { white() }
}

pub fn list_selected_muted() -> Hsla {
    if state().light {
        muted()
    } else {
        with_alpha(0xffffff, 0.78)
    }
}

pub fn list_selected_soft() -> Hsla {
    if state().light {
        muted_soft()
    } else {
        with_alpha(0xffffff, 0.64)
    }
}

/// Text colour on top of a message bubble (readable over the chosen fill).
pub fn bubble_text(outgoing: bool) -> Hsla {
    let base = if outgoing {
        bubble_out_start()
    } else {
        bubble_in_base()
    };
    color(readable_text_color(base))
}

/// Reply quote / inline card surface inside a message bubble.
pub fn bubble_surface(outgoing: bool) -> Hsla {
    let text_rgb = readable_text_color(if outgoing {
        bubble_out_start()
    } else {
        bubble_in_base()
    });
    rgba_color(text_rgb, if outgoing { 0.12 } else { 0.08 })
}

pub fn bubble_meta(outgoing: bool) -> Hsla {
    let text_rgb = readable_text_color(if outgoing {
        bubble_out_start()
    } else {
        bubble_in_base()
    });
    rgba_color(text_rgb, if outgoing { 0.74 } else { 0.58 })
}

/// Font size (px) of message bubble text.
pub fn bubble_font_size() -> f32 {
    state().bubble_font_size
}

/// First-letter avatar fill derived from a name (web `gradientFor`).
pub fn avatar_gradient(name: &str) -> Background {
    let mut hash: u32 = 0;
    for ch in name.chars() {
        hash = (hash.wrapping_mul(31).wrapping_add(ch as u32)) % 360;
    }
    let from = hsla(hash as f32 / 360., 0.58, 0.42, 1.);
    let to = hsla(((hash + 42) % 360) as f32 / 360., 0.62, 0.30, 1.);
    linear_gradient(135., linear_color_stop(from, 0.), linear_color_stop(to, 1.))
}

/// Unread count badge fill.
pub fn badge_red() -> Hsla {
    color(0xfa5151)
}

pub fn white() -> Hsla {
    color(0xffffff)
}

/// Warning-tinted surface for badges and banners.
pub fn warning_alpha(alpha: f32) -> Hsla {
    with_alpha(WARNING, alpha)
}
