#[cfg(not(target_arch = "wasm32"))]
const ICON_PNG: &[u8] = include_bytes!("../assets/icons/512x512/hexu.png");

/// Decodes the embedded hexu PNG icon for Wayland and X11 window chrome.
#[cfg(not(target_arch = "wasm32"))]
pub fn app_icon() -> egui::IconData {
    match eframe::icon_data::from_png_bytes(ICON_PNG) {
        Ok(icon) => icon,
        Err(err) => {
            log::warn!("failed to decode embedded app icon: {err}");
            egui::IconData::default()
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn app_icon() -> egui::IconData {
    egui::IconData::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_decodes_as_rgba_squircle() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (512, 512));
        assert_eq!(icon.rgba.len(), 512 * 512 * 4);
        // Transparent corner outside the squircle, opaque dark tile inside.
        assert_eq!(icon.rgba[3], 0);
        let top_tile = (40 * 512 + 256) * 4;
        assert_eq!(icon.rgba[top_tile + 3], 255);
    }
}
