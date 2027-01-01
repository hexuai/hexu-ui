use std::sync::{Arc, OnceLock};

use egui::Ui;

use crate::dictation::{self, InputDevices};
use crate::theme::Palette;

use super::widgets::{self, SelectStyle};

pub(crate) fn show(ui: &mut Ui, p: &Palette, selected: &mut Option<String>) -> bool {
    type Devices = Arc<OnceLock<InputDevices>>;
    let id = ui.make_persistent_id("dictation_input_devices");
    let devices = ui.data(|data| data.get_temp::<Devices>(id));
    let label = selected.as_deref().unwrap_or("System default");
    let mut next = selected.clone();
    let response = widgets::select(
        ui,
        p,
        "dictation_input",
        label,
        SelectStyle {
            width: Some(190.0),
            max_text_width: 166.0,
            menu_width: 240.0,
            ..Default::default()
        },
        |ui| {
            if ui
                .selectable_label(selected.is_none(), "System default")
                .clicked()
            {
                next = None;
                ui.close();
            }
            match devices.as_ref().and_then(|devices| devices.get()) {
                None => {
                    ui.label("Finding inputs…");
                }
                Some(devices) if devices.is_empty() => {
                    ui.label("No additional inputs found.");
                }
                Some(devices) => {
                    for device in devices {
                        if ui
                            .selectable_label(selected.as_ref() == Some(device), device)
                            .clicked()
                        {
                            next = Some(device.clone());
                            ui.close();
                        }
                    }
                }
            }
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ComboBox,
            ui.is_enabled(),
            "Dictation microphone",
        )
    });
    if response.clicked()
        && devices
            .as_ref()
            .is_none_or(|devices| devices.get().is_some())
    {
        let devices = dictation::input_devices(ui.ctx().clone());
        ui.data_mut(|data| data.insert_temp(id, devices));
    }
    let changed = *selected != next;
    *selected = next;
    changed
}
