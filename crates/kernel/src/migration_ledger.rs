//! The migrations each store has landed, kept in `api/migrations/<store>.sql`, so a test fails when one changes.
//!
//! A database records how far it migrated as a number (`user_version`), not what it ran. A migration list that is
//! edited or reset in place (e7a0001d rewrote the memories schema and restarted its list) makes every database
//! migrated by the old list read as the new one, and it fails to open or reads the wrong columns (49e648b0 repaired
//! that). So a landed migration never changes and never goes: a change appends a new one. Dev builds and scratch homes
//! run landed migrations too, so the rule starts at landing, not at a release.
//!
//! Each store's tests call [`check`] with its list. `mise run migrations-update` sets `KTRLR_MIGRATIONS_UPDATE=1` to write
//! new migrations to the ledger; it still refuses a changed or removed one.

use std::path::PathBuf;

const UPDATE_VAR: &str = "KTRLR_MIGRATIONS_UPDATE";
const MARK: &str = "-- ktrlr migration ";

/// Panics unless `migrations` starts with every migration in `api/migrations/<store>.sql`, unchanged. With
/// `KTRLR_MIGRATIONS_UPDATE=1`, a list that only appends is written to the ledger instead of failing.
pub fn check(store: &str, migrations: &[&str]) {
    let path = ledger_dir().join(format!("{store}.sql"));
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let landed = parse(&text);
    if let Err(problem) = compare(&landed, migrations) {
        panic!(
            "{store}: {problem}. A landed migration never changes: a database migrated by it would read as the new one. Put the change in a new \
             migration at the end of the list. Ledger: {}",
            path.display()
        );
    }
    if landed.len() == migrations.len() {
        return;
    }
    if std::env::var_os(UPDATE_VAR).is_some() {
        std::fs::create_dir_all(ledger_dir()).expect("cannot make api/migrations");
        std::fs::write(&path, render(migrations)).expect("cannot write the migration ledger");
        return;
    }
    panic!("{store}: {} migration(s) are not in the ledger yet. Run `mise run migrations-update` and commit {}", migrations.len() - landed.len(), path.display());
}

fn ledger_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../api/migrations")
}

fn compare(landed: &[String], migrations: &[&str]) -> Result<(), String> {
    if migrations.len() < landed.len() {
        return Err(format!("the list has {} migrations, and {} landed", migrations.len(), landed.len()));
    }
    match landed.iter().zip(migrations).position(|(was, now)| was != now) {
        Some(index) => Err(format!("migration {} (index {index}) changed since it landed", index + 1)),
        None => Ok(()),
    }
}

fn render(migrations: &[&str]) -> String {
    migrations.iter().enumerate().map(|(index, sql)| format!("{MARK}{}\n{sql}\n", index + 1)).collect()
}

fn parse(text: &str) -> Vec<String> {
    let mut migrations: Vec<String> = Vec::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with(MARK) {
            migrations.push(String::new());
        } else if let Some(sql) = migrations.last_mut() {
            sql.push_str(line);
        }
    }
    // `render` ends each migration with one newline of its own.
    for sql in &mut migrations {
        sql.pop();
    }
    migrations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ledger_reads_back_exactly_what_it_wrote() {
        let migrations = ["\nCREATE INDEX a_x ON a (x);\n", "ALTER TABLE a ADD y;", ""];
        assert_eq!(parse(&render(&migrations)), migrations);
    }

    #[test]
    fn appending_passes_and_a_changed_or_dropped_migration_fails() {
        let landed = vec!["CREATE INDEX a_x ON a (x);".to_owned(), "ALTER TABLE a ADD y;".to_owned()];
        assert_eq!(compare(&landed, &["CREATE INDEX a_x ON a (x);", "ALTER TABLE a ADD y;", "ALTER TABLE a ADD z;"]), Ok(()));
        assert_eq!(compare(&landed, &["CREATE INDEX a_x ON a (x, scope);", "ALTER TABLE a ADD y;"]), Err("migration 1 (index 0) changed since it landed".to_owned()));
        assert_eq!(compare(&landed, &["CREATE INDEX a_x ON a (x, scope);"]), Err("the list has 1 migrations, and 2 landed".to_owned()));
    }
}
