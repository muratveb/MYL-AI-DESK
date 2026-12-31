use std::time::Duration;

use desk_core::format_recovery_key;
use reqwest::Client;
use serde_json::json;
use tracing::{info, warn};

use crate::store::Store;

#[derive(Clone)]
pub enum MailProvider {
    SupabaseEdge {
        function_url: String,
        service_key: String,
    },
    Resend {
        api_key: String,
        from: String,
    },
    Brevo {
        api_key: String,
        from_email: String,
        from_name: String,
    },
    LocalOutbox,
}

#[derive(Clone)]
pub struct Mailer {
    client: Client,
    provider: MailProvider,
}

impl Mailer {
    pub fn from_env() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();

        let from = std::env::var("MAIL_FROM")
            .unwrap_or_else(|_| "MYL AI DESK <noreply@mylaidesk.muratyalcin.com.tr>".to_string());

        let provider = if let (Ok(fn_url), Ok(sk)) = (
            std::env::var("SUPABASE_EMAIL_FUNCTION_URL"),
            std::env::var("SUPABASE_SERVICE_ROLE_KEY"),
        ) && !fn_url.trim().is_empty()
            && !sk.trim().is_empty()
        {
            info!("E-posta modu: Supabase Edge Function ({fn_url})");
            MailProvider::SupabaseEdge {
                function_url: fn_url,
                service_key: sk,
            }
        } else if let Ok(key) = std::env::var("RESEND_API_KEY")
            && !key.trim().is_empty()
        {
            info!("E-posta modu: Resend API");
            MailProvider::Resend { api_key: key, from }
        } else if let Ok(key) = std::env::var("BREVO_API_KEY")
            && !key.trim().is_empty()
        {
            info!("E-posta modu: Brevo API");
            let from_email = std::env::var("MAIL_FROM_EMAIL")
                .unwrap_or_else(|_| "noreply@mylaidesk.muratyalcin.com.tr".to_string());
            MailProvider::Brevo {
                api_key: key,
                from_email,
                from_name: "MYL AI DESK".to_string(),
            }
        } else {
            info!("E-posta modu: Yerel Outbox (Admin Paneli -> E-posta Kayıtları sekmesinde görünür)");
            MailProvider::LocalOutbox
        };

        Self { client, provider }
    }

    pub fn local_only() -> Self {
        Self {
            client: Client::new(),
            provider: MailProvider::LocalOutbox,
        }
    }

    pub fn mode_name(&self) -> &'static str {
        match self.provider {
            MailProvider::SupabaseEdge { .. } => "supabase_edge",
            MailProvider::Resend { .. } => "resend",
            MailProvider::Brevo { .. } => "brevo",
            MailProvider::LocalOutbox => "local_outbox",
        }
    }

    async fn dispatch(&self, to: &str, subject: &str, text: &str, html: &str) -> bool {
        match &self.provider {
            MailProvider::SupabaseEdge {
                function_url,
                service_key,
            } => {
                let res = self
                    .client
                    .post(function_url)
                    .bearer_auth(service_key)
                    .json(&json!({ "to": to, "subject": subject, "text": text, "html": html }))
                    .send()
                    .await;
                match res {
                    Ok(r) if r.status().is_success() => true,
                    Ok(r) => {
                        warn!("Supabase email HTTP {}", r.status());
                        false
                    }
                    Err(e) => {
                        warn!("Supabase email error: {e}");
                        false
                    }
                }
            }
            MailProvider::Resend { api_key, from } => {
                let res = self
                    .client
                    .post("https://api.resend.com/emails")
                    .bearer_auth(api_key)
                    .json(&json!({
                        "from": from,
                        "to": [to],
                        "subject": subject,
                        "text": text,
                        "html": html,
                    }))
                    .send()
                    .await;
                match res {
                    Ok(r) if r.status().is_success() => true,
                    Ok(r) => {
                        warn!("Resend email HTTP {}", r.status());
                        false
                    }
                    Err(e) => {
                        warn!("Resend email error: {e}");
                        false
                    }
                }
            }
            MailProvider::Brevo {
                api_key,
                from_email,
                from_name,
            } => {
                let res = self
                    .client
                    .post("https://api.brevo.com/v3/smtp/email")
                    .header("api-key", api_key)
                    .json(&json!({
                        "sender": { "email": from_email, "name": from_name },
                        "to": [{ "email": to }],
                        "subject": subject,
                        "textContent": text,
                        "htmlContent": html,
                    }))
                    .send()
                    .await;
                match res {
                    Ok(r) if r.status().is_success() => true,
                    Ok(r) => {
                        warn!("Brevo email HTTP {}", r.status());
                        false
                    }
                    Err(e) => {
                        warn!("Brevo email error: {e}");
                        false
                    }
                }
            }
            MailProvider::LocalOutbox => true,
        }
    }

    pub async fn send_recovery_key_email(
        &self,
        store: &dyn Store,
        to_email: &str,
        alias: &str,
        device_id: &str,
        recovery_key: &str,
    ) -> bool {
        let grouped = format_recovery_key(recovery_key);
        let subject = format!("MYL AI DESK — {alias} 64 Haneli Kurtarma Anahtarınız");
        let text = format!(
            "Merhaba,\n\n\
             '{alias}' takma adınız başarıyla kaydedildi.\n\
             16 Haneli Bağlantı ID: {device_id}\n\n\
             64 Haneli Kurtarma Anahtarınız:\n{grouped}\n\n\
             Bilgisayarınıza format attığınızda bu e-posta adresiniz, yukarıdaki\n\
             64 haneli kurtarma anahtarı ve e-postanıza gelecek 6 haneli doğrulama\n\
             kodu ile aynı @myldesk isminizi geri alabilirsiniz.\n\n\
             Bu e-postayı güvenli bir yerde saklayın.\n— MYL AI DESK"
        );
        let html = format!(
            "<div style=\"font-family:Segoe UI,Arial,sans-serif;background:#070b13;color:#e2e8f0;padding:24px;border-radius:12px;\">\
             <h2 style=\"color:#38bdf8;margin:0 0 8px;\">MYL AI DESK</h2>\
             <p><strong>{alias}</strong> takma adınız başarıyla kaydedildi.</p>\
             <p style=\"color:#94a3b8;\">16 Haneli ID: <code>{device_id}</code></p>\
             <div style=\"background:#0c1220;border:1px solid #38bdf855;border-radius:8px;padding:14px;font-family:monospace;color:#6ee7b7;font-size:14px;word-break:break-all;\">{grouped}</div>\
             <p style=\"color:#94a3b8;font-size:12px;margin-top:16px;\">Format sonrasında bu e-posta adresi, 64 haneli kurtarma kodu ve 6 haneli doğrulama kodu ile isminizi geri alabilirsiniz.</p>\
             </div>"
        );

        let sent = self.dispatch(to_email, &subject, &text, &html).await;
        let status = if sent {
            if self.mode_name() == "local_outbox" {
                "queued_local"
            } else {
                "sent"
            }
        } else {
            "failed"
        };
        // In production email providers, redact the plaintext 64-char recovery key from the DB log.
        let stored_body = if self.mode_name() == "local_outbox" {
            text
        } else {
            format!("'{alias}' için 64 haneli kurtarma anahtarı {to_email} adresine gönderildi (güvenlik gereği veritabanı günlüğünde gizlendi).")
        };
        let _ = store
            .add_mail_log(
                to_email,
                &subject,
                &stored_body,
                "recovery_key",
                self.mode_name(),
                status,
            )
            .await;
        sent
    }

    pub async fn send_recovery_otp_email(
        &self,
        store: &dyn Store,
        to_email: &str,
        alias: &str,
        otp_code: &str,
    ) -> bool {
        let subject = format!("MYL AI DESK — {alias} Doğrulama Kodu: {otp_code}");
        let text = format!(
            "Merhaba,\n\n\
             '{alias}' takma adınızı kurtarmak için 6 haneli doğrulama kodunuz:\n\n\
             {otp_code}\n\n\
             Bu kod 10 dakika boyunca geçerlidir ve yalnızca 1 kez kullanılabilir.\n\
             Bu işlemi siz başlatmadıysanız e-postayı dikkate almayın.\n\n\
             — MYL AI DESK"
        );
        let html = format!(
            "<div style=\"font-family:Segoe UI,Arial,sans-serif;background:#070b13;color:#e2e8f0;padding:24px;border-radius:12px;\">\
             <h2 style=\"color:#38bdf8;margin:0 0 8px;\">MYL AI DESK</h2>\
             <p><strong>{alias}</strong> kurtarma işlemi için 6 haneli doğrulama kodunuz:</p>\
             <div style=\"background:#0c1220;border:1px solid #34d39966;border-radius:8px;padding:16px;font-family:monospace;color:#6ee7b7;font-size:28px;letter-spacing:8px;text-align:center;font-weight:bold;\">{otp_code}</div>\
             <p style=\"color:#94a3b8;font-size:12px;margin-top:16px;\">Kod 10 dakika geçerlidir.</p>\
             </div>"
        );

        let sent = self.dispatch(to_email, &subject, &text, &html).await;
        let status = if sent {
            if self.mode_name() == "local_outbox" {
                "queued_local"
            } else {
                "sent"
            }
        } else {
            "failed"
        };
        let stored_body = if self.mode_name() == "local_outbox" {
            text
        } else {
            format!("'{alias}' kurtarma işlemi için 6 haneli OTP {to_email} adresine gönderildi.")
        };
        let _ = store
            .add_mail_log(
                to_email,
                &subject,
                &stored_body,
                "otp_code",
                self.mode_name(),
                status,
            )
            .await;
        sent
    }
}
