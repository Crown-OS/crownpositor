//! A settings file that does not parse, because the user is halfway through
//! editing it: nothing may write over it, and the settings in use stay.
//!
//! One test function, because `CROWN_CONFIG_DIR` is process-global and cargo
//! runs test functions on parallel threads.

use config::{Compositor, Config, edit_section};
use crownos_config::{CONFIG_DIR_ENV, path_for};

const COMPLETE: &str = r#"(startup: ["my-program"], focus_follows_mouse: true)"#;
const HALF_TYPED: &str = r#"(startup: ["my-program"], focus_follows_mouse: "#;

#[test]
fn a_file_that_does_not_parse_is_kept_and_so_are_the_settings_in_use() {
    let directory = std::env::temp_dir().join(format!("crown-unparseable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create a config directory");
    // SAFETY: this is the only test in the binary, and nothing else has been
    // spawned yet.
    unsafe { std::env::set_var(CONFIG_DIR_ENV, &directory) };
    let file = path_for(Compositor::SECTION);

    std::fs::write(&file, COMPLETE).expect("write compositor.ron");
    let in_use = Config::load();
    assert_eq!(in_use.compositor.startup, ["my-program"]);

    std::fs::write(&file, HALF_TYPED).expect("write compositor.ron");
    let edited = edit_section(Compositor::SECTION, |compositor: &mut Compositor| {
        compositor.primary_output = Some("DP-1".to_owned());
    });
    let on_disk = std::fs::read_to_string(&file).expect("read compositor.ron");
    assert_eq!(on_disk, HALF_TYPED, "the half-typed file was written over");
    assert!(edited.is_err());

    let reloaded = in_use.reload();
    assert_eq!(reloaded.compositor.startup, ["my-program"]);
    assert!(reloaded.compositor.focus_follows_mouse);

    std::fs::write(&file, COMPLETE).expect("write compositor.ron");
    edit_section(Compositor::SECTION, |compositor: &mut Compositor| {
        compositor.primary_output = Some("DP-1".to_owned());
    })
    .expect("a file that parses is edited");
    let edited = in_use.reload().compositor;
    assert_eq!(edited.primary_output.as_deref(), Some("DP-1"));
    assert_eq!(edited.startup, ["my-program"]);

    unsafe { std::env::remove_var(CONFIG_DIR_ENV) };
    let _ = std::fs::remove_dir_all(&directory);
}
