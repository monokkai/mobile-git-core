use git2::ConfigLevel;
use gitcore_runtime::{
    SERVER_CONNECT_TIMEOUT_MILLISECONDS, SERVER_READ_TIMEOUT_MILLISECONDS, initialize,
};

#[test]
fn initialize_sets_timeouts_and_isolates_from_external_config() {
    initialize().unwrap();
    initialize().unwrap();

    let connect = unsafe { git2::opts::get_server_connect_timeout_in_milliseconds() }.unwrap();
    let read = unsafe { git2::opts::get_server_timeout_in_milliseconds() }.unwrap();
    assert_eq!(connect, SERVER_CONNECT_TIMEOUT_MILLISECONDS);
    assert_eq!(read, SERVER_READ_TIMEOUT_MILLISECONDS);

    for level in [
        ConfigLevel::ProgramData,
        ConfigLevel::System,
        ConfigLevel::XDG,
        ConfigLevel::Global,
    ] {
        let path = unsafe { git2::opts::get_search_path(level) }.unwrap();
        assert!(path.as_bytes().is_empty(), "{level:?} -> {path:?}");
    }
}
