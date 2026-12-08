//! Sends the outbox: sign-in mail that `Auth` queues in `mail_outbox`, through the `smtp` relay in `cloud.json`,
//! or into the log when `dev_log_mail` is on. A failed send is tried again with a growing wait; an edit to either
//! key makes every waiting mail due at once, so fixing a broken relay does not wait out the backoff.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lettre::message::Mailbox;
use lettre::message::header::ContentType;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use rusqlite::{OptionalExtension, params};
use tokio::sync::watch;

use crate::auth::{Auth, Clock, Mail};
use crate::config::{Config, Smtp};
use crate::store::Store;

const FIRST_RETRY_MS: i64 = 5_000;
const LAST_RETRY_MS: i64 = 5 * 60 * 1000;
/// How long one SMTP exchange may take. A sign-in code is worth little after a minute.
const SEND_TIMEOUT: Duration = Duration::from_secs(20);

/// Checks an `smtp` block when `cloud.json` loads, so a typo is a bad edit and not a failed send later.
pub fn check_smtp(smtp: &Smtp) -> Result<(), String> {
    let (scheme, rest) = smtp
        .url
        .split_once("://")
        .ok_or_else(|| format!("url {:?} is not a URL", smtp.url))?;
    if scheme != "smtp" && scheme != "smtps" {
        return Err(format!(
            "url {:?} starts with smtps:// or smtp://",
            smtp.url
        ));
    }
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority
        .rsplit_once('@')
        .is_some_and(|(user, _)| user.contains(':'))
    {
        return Err("put the password in password_file, not in url".into());
    }
    AsyncSmtpTransport::<Tokio1Executor>::from_url(&smtp.url)
        .map_err(|e| format!("url {:?}: {e}", smtp.url))?;
    smtp.from
        .parse::<Mailbox>()
        .map_err(|e| format!("from {:?}: {e}", smtp.from))?;
    Ok(())
}

enum Delivery {
    Log,
    Smtp {
        transport: Box<AsyncSmtpTransport<Tokio1Executor>>,
        from: Mailbox,
    },
    /// The relay is set but cannot be used now, such as an unreadable password file. Every send fails with this.
    Broken(String),
    Nowhere,
}

fn delivery(config: &Config, data: &Path) -> Delivery {
    if config.dev_log_mail {
        return Delivery::Log;
    }
    let Some(smtp) = &config.smtp else {
        return Delivery::Nowhere;
    };
    match smtp_transport(smtp, data) {
        Ok((transport, from)) => Delivery::Smtp {
            transport: Box::new(transport),
            from,
        },
        Err(e) => Delivery::Broken(e),
    }
}

fn smtp_transport(
    smtp: &Smtp,
    data: &Path,
) -> Result<(AsyncSmtpTransport<Tokio1Executor>, Mailbox), String> {
    let url = match &smtp.password_file {
        None => smtp.url.clone(),
        Some(file) => {
            let path = data.join(file);
            let password = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read password_file {}: {e}", path.display()))?;
            with_password(&smtp.url, password.trim())?
        }
    };
    let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(&url)
        .map_err(|e| format!("smtp url: {e}"))?
        .timeout(Some(SEND_TIMEOUT))
        .build();
    let from = smtp
        .from
        .parse::<Mailbox>()
        .map_err(|e| format!("smtp from: {e}"))?;
    Ok((transport, from))
}

/// Puts the password into the URL's user info, where lettre reads it. lettre takes credentials only from a URL
/// that has a password, and `cloud.json` keeps the password out of its own URL.
fn with_password(url: &str, password: &str) -> Result<String, String> {
    let (scheme, rest) = url.split_once("://").ok_or("smtp url is not a URL")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let (user, host) = authority
        .rsplit_once('@')
        .ok_or("password_file needs a user in the smtp url, such as smtps://user@host")?;
    Ok(format!(
        "{scheme}://{user}:{}@{host}{tail}",
        percent_encode(password)
    ))
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn backoff_ms(attempts: i64) -> i64 {
    let doublings = (attempts - 1).clamp(0, 20) as u32;
    (FIRST_RETRY_MS << doublings).min(LAST_RETRY_MS)
}

pub struct Outbox {
    pub auth: Auth,
    pub store: Store,
    pub config: watch::Receiver<Arc<Config>>,
    pub data: PathBuf,
    pub clock: Clock,
}

impl Outbox {
    /// Sends due mail until the config watch ends.
    pub async fn run(mut self) {
        let queued = self.auth.mail_queued();
        let mut settings = mail_settings(&self.config.borrow());
        let mut warned = false;
        loop {
            let config = self.config.borrow().clone();
            let delivery = delivery(&config, &self.data);
            let wait = if let Delivery::Nowhere = delivery {
                if !warned && self.next_due().is_some() {
                    tracing::warn!(
                        "sign-in mail is waiting: set smtp, or dev_log_mail for development, in cloud.json"
                    );
                    warned = true;
                }
                None
            } else {
                warned = false;
                self.send_due(&delivery).await;
                self.next_due().map(|at| {
                    Duration::from_millis((at - self.now()).clamp(0, LAST_RETRY_MS) as u64)
                })
            };
            tokio::select! {
                _ = queued.notified() => {}
                changed = self.config.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let now = mail_settings(&self.config.borrow());
                    if now != settings {
                        settings = now;
                        self.retry_now();
                    }
                }
                _ = sleep_or_forever(wait) => {}
            }
        }
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    async fn send_due(&self, delivery: &Delivery) {
        let due = match self.auth.pending_mail() {
            Ok(due) => due,
            Err(e) => {
                tracing::error!(error = %e, "cannot read the outbox");
                return;
            }
        };
        for mail in due {
            let sent = send(delivery, &mail).await;
            let now = self.now();
            let recorded = match &sent {
                Ok(()) => self.store.with(|c| {
                    c.execute(
                        "UPDATE mail_outbox SET sent_at = ?2, last_error = NULL WHERE id = ?1",
                        params![mail.id, now],
                    )
                }),
                Err(error) => {
                    tracing::warn!(mail = %mail.id, %error, "sign-in mail not sent; it will be tried again");
                    self.store.with(|c| {
                        let attempts: i64 = c.query_row(
                            "UPDATE mail_outbox SET attempts = attempts + 1, last_error = ?2 WHERE id = ?1 RETURNING attempts",
                            params![mail.id, error],
                            |r| r.get(0),
                        )?;
                        c.execute(
                            "UPDATE mail_outbox SET next_at = ?2 WHERE id = ?1",
                            params![mail.id, now + backoff_ms(attempts)],
                        )
                    })
                }
            };
            if let Err(e) = recorded {
                tracing::error!(error = %format!("{e:#}"), mail = %mail.id, "cannot record a send");
            }
        }
    }

    fn next_due(&self) -> Option<i64> {
        self.store
            .with(|c| {
                c.query_row(
                    "SELECT MIN(next_at) FROM mail_outbox WHERE sent_at IS NULL",
                    [],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()
            })
            .ok()
            .flatten()
            .flatten()
    }

    fn retry_now(&self) {
        let now = self.now();
        if let Err(e) = self.store.with(|c| {
            c.execute(
                "UPDATE mail_outbox SET next_at = ?1 WHERE sent_at IS NULL AND next_at > ?1",
                [now],
            )
        }) {
            tracing::error!(error = %format!("{e:#}"), "cannot reschedule the outbox");
        }
    }
}

fn mail_settings(config: &Config) -> (Option<Smtp>, bool) {
    (config.smtp.clone(), config.dev_log_mail)
}

async fn sleep_or_forever(wait: Option<Duration>) {
    match wait {
        Some(wait) => tokio::time::sleep(wait).await,
        None => std::future::pending().await,
    }
}

async fn send(delivery: &Delivery, mail: &Mail) -> Result<(), String> {
    match delivery {
        Delivery::Log => {
            tracing::info!(to = %mail.to, subject = %mail.subject, body = %mail.body, "dev_log_mail: mail written here instead of sent");
            Ok(())
        }
        Delivery::Smtp { transport, from } => {
            let to = mail
                .to
                .parse::<Mailbox>()
                .map_err(|e| format!("recipient {:?}: {e}", mail.to))?;
            let message = Message::builder()
                .from(from.clone())
                .to(to)
                .subject(&mail.subject)
                .header(ContentType::TEXT_PLAIN)
                .body(mail.body.clone())
                .map_err(|e| e.to_string())?;
            transport
                .send(message)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        Delivery::Broken(error) => Err(error.clone()),
        Delivery::Nowhere => Err("no smtp in cloud.json".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_password_goes_into_the_url_encoded() {
        assert_eq!(
            with_password("smtps://apikey@mail.example.com:465", "p@ss:w/rd").unwrap(),
            "smtps://apikey:p%40ss%3Aw%2Frd@mail.example.com:465"
        );
        assert_eq!(
            with_password("smtp://a%40b.c@mail:587/ehlo?tls=required", "x").unwrap(),
            "smtp://a%40b.c:x@mail:587/ehlo?tls=required"
        );
        assert!(with_password("smtps://mail.example.com", "x").is_err());
    }

    #[test]
    fn retries_wait_longer_up_to_five_minutes() {
        assert_eq!(backoff_ms(1), 5_000);
        assert_eq!(backoff_ms(2), 10_000);
        assert_eq!(backoff_ms(7), LAST_RETRY_MS);
        assert_eq!(backoff_ms(500), LAST_RETRY_MS);
    }

    #[test]
    fn a_password_file_is_read_relative_to_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let smtp = Smtp {
            url: "smtps://apikey@mail.example.com".into(),
            from: "ktrlr cloud <cloud@example.com>".into(),
            password_file: Some("smtp-password".into()),
        };
        let missing = smtp_transport(&smtp, dir.path()).err().unwrap();
        assert!(missing.contains("password_file"), "{missing}");
        std::fs::write(dir.path().join("smtp-password"), "secret\n").unwrap();
        assert!(smtp_transport(&smtp, dir.path()).is_ok());
    }
}
