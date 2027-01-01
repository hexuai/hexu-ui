//! Keeps the Vulkan loader from loading the software driver of Mesa when there is a graphics card.
//! It brings LLVM, and costs about as much as the rest of the GPU setup.

use std::sync::atomic::{AtomicU8, Ordering};

const NAME: &str = "VK_LOADER_DRIVERS_DISABLE";
/// `lvp_icd.json`, or with the architecture in the name.
const SETTING: &[u8] = b"VK_LOADER_DRIVERS_DISABLE=*lvp*\0";
/// What the environment points to. [`allow_all`] cuts it off after the `=`, which is one store and
/// so safe while other threads read the environment, unlike `setenv`.
static ENTRY: [AtomicU8; SETTING.len()] = [const { AtomicU8::new(0) }; SETTING.len()];

/// The user has a say in which driver is used.
const CHOICES: [&str; 6] = [
    NAME,
    "VK_LOADER_DRIVERS_SELECT",
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "VK_ADD_DRIVER_FILES",
    "MESA_VK_DEVICE_SELECT",
];

/// The kernel drivers of cards that have a Vulkan driver.
const CARDS: [&str; 5] = ["amdgpu", "i915", "xe", "nvidia", "nouveau"];

fn has_card(kernel_drivers: impl Iterator<Item = String>) -> bool {
    kernel_drivers.into_iter().any(|driver| CARDS.contains(&driver.as_str()))
}

fn kernel_drivers() -> impl Iterator<Item = String> {
    std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().filter_map(|entry| {
        entry.file_name().to_str()?.starts_with("renderD").then_some(())?;
        let driver = std::fs::read_link(entry.path().join("device/driver")).ok()?;
        Some(driver.file_name()?.to_str()?.to_owned())
    })
}

/// Leaves the software driver out until [`allow_all`]. Call it before the first thread starts.
pub fn leave_out_software() {
    let chosen = |name: &&str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if CHOICES.iter().any(|name| chosen(&name)) || !has_card(kernel_drivers()) {
        return;
    }
    for (place, byte) in ENTRY.iter().zip(SETTING) {
        place.store(*byte, Ordering::Relaxed);
    }
    // SAFETY: there is only this thread, and `ENTRY` ends with a zero and lives as long as the process.
    unsafe { libc::putenv(ENTRY.as_ptr().cast_mut().cast()) };
}

/// Lets later instances, and the programs that `hexu-ui` starts, use every driver.
pub fn allow_all() {
    ENTRY[NAME.len() + 1].store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_card_with_a_vulkan_driver_leaves_the_software_driver_out() {
        let has = |drivers: &[&str]| has_card(drivers.iter().map(|driver| (*driver).to_owned()));
        assert!(has(&["amdgpu"]));
        assert!(has(&["virtio-pci", "nvidia"]));
        assert!(!has(&["virtio-pci"]));
        assert!(!has(&[]));
    }

    #[test]
    fn programs_that_hexu_ui_starts_get_an_empty_setting() {
        // In a process of its own: the environment of this one belongs to all tests.
        const CHILD: &str = "HEXU_UI_TEST_VULKAN_DRIVERS";
        if std::env::var_os(CHILD).is_none() {
            let run = std::process::Command::new(std::env::current_exe().expect("the test program"))
                .args(["--exact", "vulkan_drivers::tests::programs_that_hexu_ui_starts_get_an_empty_setting"])
                .args(["--test-threads=1", "--nocapture"])
                .env(CHILD, "1")
                .env_remove(NAME)
                .status()
                .expect("run the test again");
            assert!(run.success());
            return;
        }
        let seen = || {
            let out = std::process::Command::new("sh")
                .args(["-c", "printf %s \"${VK_LOADER_DRIVERS_DISABLE-unset}\""])
                .output()
                .expect("run sh");
            String::from_utf8(out.stdout).expect("text")
        };
        assert_eq!(seen(), "unset");
        for (place, byte) in ENTRY.iter().zip(SETTING) {
            place.store(*byte, Ordering::Relaxed);
        }
        unsafe { libc::putenv(ENTRY.as_ptr().cast_mut().cast()) };
        assert_eq!(seen(), "*lvp*");
        allow_all();
        assert_eq!(seen(), "");
    }
}
