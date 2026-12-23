//! The phones this daemon sends push notifications to (`push.register`). A row holds the phone's relay handle and note
//! key, so no type here derives `Debug` and no query error may quote a value.

use rusqlite::{OptionalExtension, Row, params};

use crate::model::{SessionError, Timestamp};
use crate::store::SessionStore;

/// One registered phone.
#[derive(Clone)]
pub struct PushPhone {
    pub machine: String,
    /// A random id the phone makes, not a hardware id.
    pub device: String,
    pub name: String,
    /// The relay's sealed device token.
    pub handle: String,
    /// The relay the handle was made at.
    pub relay: String,
    /// The AES-256 key the notes for this phone are sealed with.
    pub key: Vec<u8>,
    pub show_question: bool,
    /// The relay refused the handle: nothing is sent until the phone registers again.
    pub stale: bool,
    pub registered_at: Timestamp,
}

const COLUMNS: &str = "machine, device, name, handle, relay, key, show_question, stale, registered_at";

fn phone(row: &Row<'_>) -> rusqlite::Result<PushPhone> {
    Ok(PushPhone {
        machine: row.get(0)?,
        device: row.get(1)?,
        name: row.get(2)?,
        handle: row.get(3)?,
        relay: row.get(4)?,
        key: row.get(5)?,
        show_question: row.get(6)?,
        stale: row.get(7)?,
        registered_at: Timestamp(row.get(8)?),
    })
}

impl SessionStore {
    /// Adds the phone, or replaces the one with its machine and device id.
    pub fn put_push_phone(&mut self, phone: &PushPhone) -> Result<(), SessionError> {
        self.conn.execute(
            &format!("INSERT OR REPLACE INTO push_phones ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![phone.machine, phone.device, phone.name, phone.handle, phone.relay, phone.key, phone.show_question, phone.stale, phone.registered_at.0],
        )?;
        Ok(())
    }

    /// The phones of `machine`, oldest registration first.
    pub fn push_phones(&self, machine: &str) -> Result<Vec<PushPhone>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {COLUMNS} FROM push_phones WHERE machine = ? ORDER BY registered_at, device"))?;
        let rows = stmt.query_map(params![machine], phone)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn push_phone(&self, machine: &str, device: &str) -> Result<Option<PushPhone>, SessionError> {
        Ok(self.conn.query_row(&format!("SELECT {COLUMNS} FROM push_phones WHERE machine = ? AND device = ?"), params![machine, device], phone).optional()?)
    }

    /// True when there was such a phone.
    pub fn delete_push_phone(&mut self, machine: &str, device: &str) -> Result<bool, SessionError> {
        Ok(self.conn.execute("DELETE FROM push_phones WHERE machine = ? AND device = ?", params![machine, device])? > 0)
    }

    /// Forgets the phone only while it still has `handle`: an answer about an old handle must not undo a new registration.
    pub fn drop_push_handle(&mut self, machine: &str, device: &str, handle: &str) -> Result<(), SessionError> {
        self.conn.execute("DELETE FROM push_phones WHERE machine = ? AND device = ? AND handle = ?", params![machine, device, handle])?;
        Ok(())
    }

    /// Marks the phone stale only while it still has `handle`, as `drop_push_handle`.
    pub fn mark_push_handle_stale(&mut self, machine: &str, device: &str, handle: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE push_phones SET stale = 1 WHERE machine = ? AND device = ? AND handle = ?", params![machine, device, handle])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registered(device: &str, handle: &str) -> PushPhone {
        PushPhone {
            machine: "local".into(),
            device: device.into(),
            name: "Phone".into(),
            handle: handle.into(),
            relay: "https://relay.example".into(),
            key: vec![7; 32],
            show_question: true,
            stale: false,
            registered_at: Timestamp(1),
        }
    }

    #[test]
    fn a_phone_is_replaced_by_its_device_id_and_an_old_handle_changes_nothing() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.put_push_phone(&registered("d1", "old")).unwrap();
        store.put_push_phone(&registered("d1", "new")).unwrap();
        store.mark_push_handle_stale("local", "d1", "old").unwrap();
        store.drop_push_handle("local", "d1", "old").unwrap();
        let phones = store.push_phones("local").unwrap();
        assert_eq!((phones.len(), phones[0].handle.as_str(), phones[0].stale), (1, "new", false));
        store.mark_push_handle_stale("local", "d1", "new").unwrap();
        assert!(store.push_phone("local", "d1").unwrap().unwrap().stale);
        assert!(store.delete_push_phone("local", "d1").unwrap() && !store.delete_push_phone("local", "d1").unwrap());
    }
}
