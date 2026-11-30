use std::sync::OnceLock;

use git2::{ConfigLevel, Error, ErrorClass, ErrorCode};

pub const SERVER_CONNECT_TIMEOUT_MILLISECONDS: i32 = 15_000;
pub const SERVER_READ_TIMEOUT_MILLISECONDS: i32 = 60_000;

const ISOLATED_CONFIG_LEVELS: [ConfigLevel; 4] = [
    ConfigLevel::ProgramData,
    ConfigLevel::System,
    ConfigLevel::XDG,
    ConfigLevel::Global,
];

struct SettingsFailure {
    code: ErrorCode,
    class: ErrorClass,
    message: String,
}

static PROCESS_SETTINGS: OnceLock<Result<(), SettingsFailure>> = OnceLock::new();

pub fn initialize() -> Result<(), Error> {
    match PROCESS_SETTINGS.get_or_init(apply_process_settings) {
        Ok(()) => Ok(()),
        Err(failure) => Err(Error::new(failure.code, failure.class, &failure.message)),
    }
}

fn apply_process_settings() -> Result<(), SettingsFailure> {
    apply_before_any_other_libgit2_use().map_err(|error| SettingsFailure {
        code: error.code(),
        class: error.class(),
        message: error.message().to_owned(),
    })
}

fn apply_before_any_other_libgit2_use() -> Result<(), Error> {
    unsafe {
        git2::opts::set_server_connect_timeout_in_milliseconds(
            SERVER_CONNECT_TIMEOUT_MILLISECONDS,
        )?;
        git2::opts::set_server_timeout_in_milliseconds(SERVER_READ_TIMEOUT_MILLISECONDS)?;
        for level in ISOLATED_CONFIG_LEVELS {
            git2::opts::set_search_path(level, "")?;
        }
    }
    Ok(())
}
