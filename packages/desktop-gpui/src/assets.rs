//! Embedded brand assets served alongside GPUI Kit's Lucide icon catalog.
//!
//! The asset source adds the Agent WeChat logo and app icon under `assets/`
//! and delegates every other path to [`gpui_kit::assets::AllAssets`].

use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

/// Brand logo used on the login screen, welcome state and chat header.
#[cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
pub const BRAND_LOGO_PNG: &str = "assets/agent-wechat-logo.png";
/// Vector source of the same brand mark (served for callers that request SVG).
#[cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
pub const BRAND_LOGO_SVG: &str = "assets/agent-wechat-logo.svg";
/// Square application icon used for the window and taskbar.
#[cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
pub const APP_ICON_PNG: &str = "assets/app-icon.png";
/// Aperture icon for the Moments entry (tinted in the navigation rail).
#[cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
pub const MOMENTS_ICON_SVG: &str = "assets/moments-icon.svg";

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let bundled: Option<&'static [u8]> = match path {
            BRAND_LOGO_PNG => Some(include_bytes!("../assets/agent-wechat-logo.png")),
            BRAND_LOGO_SVG => Some(include_bytes!("../assets/agent-wechat-logo.svg")),
            APP_ICON_PNG => Some(include_bytes!("../assets/app-icon.png")),
            MOMENTS_ICON_SVG => Some(include_bytes!("../assets/moments-icon.svg")),
            _ => None,
        };
        if let Some(bytes) = bundled {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names = gpui_kit::assets::AllAssets.list(path)?;
        for name in [
            BRAND_LOGO_PNG,
            BRAND_LOGO_SVG,
            APP_ICON_PNG,
            MOMENTS_ICON_SVG,
        ] {
            if name.starts_with(path) {
                names.push(SharedString::from(name));
            }
        }
        Ok(names)
    }
}

/// Decodes the bundled square icon for platforms that take a window icon
/// image directly (X11).
#[cfg(feature = "chat-slice")]
pub fn window_icon() -> std::sync::Arc<image::RgbaImage> {
    let decoded = image::load_from_memory(include_bytes!("../assets/app-icon.png"))
        .expect("bundled app icon");
    std::sync::Arc::new(decoded.to_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_brand_assets_and_icons() {
        let source = AppAssets;
        let logo = source
            .load(BRAND_LOGO_PNG)
            .expect("brand asset lookup")
            .expect("brand logo present");
        assert!(logo.starts_with(b"\x89PNG"));
        let svg = source
            .load(BRAND_LOGO_SVG)
            .expect("brand svg lookup")
            .expect("brand svg present");
        assert!(svg.windows(4).any(|window| window == b"<svg"));
        let icon = source.load("icons/search.svg");
        assert!(matches!(icon, Ok(Some(_))), "Lucide icons still resolve");
        let moments = source
            .load(MOMENTS_ICON_SVG)
            .expect("moments icon lookup")
            .expect("moments icon present");
        assert!(moments.windows(4).any(|window| window == b"<svg"));
        let names = source.list("assets/").expect("asset listing");
        assert!(names.iter().any(|name| name == BRAND_LOGO_PNG));
        assert!(names.iter().any(|name| name == MOMENTS_ICON_SVG));
    }
}
