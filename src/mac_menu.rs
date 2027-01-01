use std::cell::RefCell;

thread_local! {
    static MENU: RefCell<(Option<egui::Context>, Vec<egui::Key>)> = RefCell::default();
}

// AppKit invokes menu actions on the same main thread as the winit event loop.
pub fn menu_key(letter: u8) {
    let Some(key) = egui::Key::from_name(&char::from(letter).to_ascii_uppercase().to_string())
    else {
        return;
    };
    MENU.with_borrow_mut(|(ctx, keys)| {
        keys.push(key);
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    });
}

pub fn drain(ctx: &egui::Context, input: &mut egui::RawInput) {
    MENU.with_borrow_mut(|(context, keys)| {
        context.get_or_insert_with(|| ctx.clone());
        for key in keys.drain(..) {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        mac_cmd: true,
                        command: true,
                        ..Default::default()
                    },
                });
            }
        }
    });
}
