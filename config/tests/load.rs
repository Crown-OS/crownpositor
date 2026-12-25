//! What the log says about the settings files when the compositor starts.
//!
//! One test function, because `CROWN_CONFIG_DIR` is process-global and cargo
//! runs test functions on parallel threads.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use config::{Compositor, Config, ContextAccess};
use crownos_config::layers::{CONFIG_HISTORY_ENV, CONFIG_LAYERS_ENV};
use crownos_config::{CONFIG_DIR_ENV, Keybinds, path_for};

const DISTRO_DEFAULTS: &str = "(focus_follows_mouse: true)";
const UNCLOSED_LIST: &str = "(\n    layout: Tiling,\n    window_rules: [\n";
const UNCLOSED_GRANTS: &str = "(apps: [";

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.lock().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn lock(&self) -> MutexGuard<'_, Vec<u8>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.lock())
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn load_with_log() -> (Config, Vec<String>) {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let config = tracing::subscriber::with_default(subscriber, Config::load);
    (config, log.lines())
}

#[test]
fn only_a_file_that_does_not_parse_gives_a_warning() {
    let directory = std::env::temp_dir().join(format!("crown-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let distro = directory.join("distro");
    std::fs::create_dir_all(&distro).expect("create the distro defaults");
    std::fs::write(distro.join("compositor.ron"), DISTRO_DEFAULTS).expect("write distro defaults");
    // SAFETY: this is the only test in the binary, and nothing else has been
    // spawned yet.
    unsafe {
        std::env::set_var(CONFIG_DIR_ENV, directory.join("user"));
        std::env::set_var(CONFIG_LAYERS_ENV, &distro);
        std::env::set_var(CONFIG_HISTORY_ENV, directory.join("history"));
    }

    let (config, log) = load_with_log();
    assert!(log.is_empty(), "a missing file is normal: {log:#?}");
    assert!(config.compositor.focus_follows_mouse);

    std::fs::create_dir_all(directory.join("user")).expect("create the user directory");
    std::fs::write(path_for(Compositor::SECTION), UNCLOSED_LIST).expect("write compositor.ron");
    std::fs::write(path_for(ContextAccess::SECTION), UNCLOSED_GRANTS)
        .expect("write context_access.ron");

    let (config, log) = load_with_log();
    let [compositor, context_access] = log.as_slice() else {
        panic!("expected one line for each broken file, got {log:#?}");
    };
    assert!(compositor.contains("WARN"), "{compositor}");
    assert!(
        compositor.contains("`compositor.ron` does not parse: 3:"),
        "{compositor}"
    );
    assert!(
        context_access.contains("`context_access.ron` does not parse: 1:"),
        "{context_access}"
    );
    assert!(
        config.compositor.focus_follows_mouse,
        "the distro defaults were lost with the user's file"
    );
    assert_eq!(config.keybinds, Keybinds::default());

    let _ = std::fs::remove_dir_all(&directory);
}
