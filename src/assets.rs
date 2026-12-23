//! Icons, fonts and wallpapers, built into the executable.

use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icons/*.svg"]
#[include = "fonts/*.ttf"]
#[include = "app/*.png"]
#[include = "wallpaper/*.svg"]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let found = Self::get(path).map(|f| f.data);
        if found.is_none() {
            log::warn!("no asset called {path}");
        }
        Ok(found)
    }
    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Self::iter().filter(|p| p.starts_with(path)).map(|p| p.to_string().into()).collect())
    }
}

pub fn load_fonts(cx: &App) {
    let fonts = Assets::iter().filter(|p| p.starts_with("fonts/")).filter_map(|p| Assets::get(&p)).map(|f| f.data).collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("loading fonts: {error:#}");
    }
}
