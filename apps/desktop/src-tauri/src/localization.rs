use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMessages {
    pub startup_error_title: String,
    pub startup_error_description: String,
    pub startup_interface_error_title: String,
    pub startup_interface_error_description: String,
    pub storage_unavailable_title: String,
    pub storage_unavailable_description: String,
    pub alternative_data_folder_title: String,
    pub webview_missing_title: String,
    pub webview_missing_description: String,
    pub smoke_failure_title: String,
    pub close_cleanup_prompt: String,
    pub close_error_title: String,
    pub close_error_description: String,
    pub downloads_folder_title: String,
}

#[derive(Deserialize)]
struct Locale {
    native: NativeMessages,
}

static ENGLISH: OnceLock<Locale> = OnceLock::new();
static PORTUGUESE: OnceLock<Locale> = OnceLock::new();

pub fn messages_for(language: Option<&str>) -> &'static NativeMessages {
    match language {
        Some("en") => {
            &ENGLISH
                .get_or_init(|| {
                    serde_json::from_str(include_str!("../../src/locales/en.json"))
                        .expect("embedded English locale must be valid")
                })
                .native
        }
        _ => {
            &PORTUGUESE
                .get_or_init(|| {
                    serde_json::from_str(include_str!("../../src/locales/pt-PT.json"))
                        .expect("embedded Portuguese locale must be valid")
                })
                .native
        }
    }
}

pub fn load_saved_language(data_dir: &Path) -> Option<String> {
    let connection = Connection::open_with_flags(
        data_dir.join("massdesk.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()?;
    connection
        .query_row(
            "SELECT value FROM settings WHERE key='language'",
            [],
            |row| row.get(0),
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::{load_saved_language, messages_for};
    use rusqlite::Connection;

    #[test]
    fn native_messages_follow_the_selected_language() {
        let english = messages_for(Some("en"));
        let portuguese = messages_for(Some("pt-PT"));

        assert!(english.close_cleanup_prompt.contains("before exiting"));
        assert!(portuguese.close_cleanup_prompt.contains("antes de sair"));
        assert_ne!(
            english.close_error_description,
            portuguese.close_error_description
        );
    }

    #[test]
    fn saved_language_is_read_without_creating_a_database() {
        let directory = tempfile::tempdir().expect("temporary directory");
        assert_eq!(load_saved_language(directory.path()), None);

        let database_path = directory.path().join("massdesk.sqlite3");
        let connection = Connection::open(database_path).expect("database");
        connection
            .execute(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
                [],
            )
            .expect("settings table");
        connection
            .execute(
                "INSERT INTO settings (key, value) VALUES ('language', 'en')",
                [],
            )
            .expect("language setting");
        drop(connection);

        assert_eq!(load_saved_language(directory.path()).as_deref(), Some("en"));
    }
}
