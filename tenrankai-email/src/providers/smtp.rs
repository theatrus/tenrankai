use async_trait::async_trait;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, MultiPart, SinglePart},
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use tracing::{debug, error};

use crate::{EmailBody, EmailError, EmailMessage, EmailProvider, EmailProviderType, SmtpConfig};

/// Port on which TLS starts with the connection. Other ports use STARTTLS.
const IMPLICIT_TLS_PORT: u16 = 465;

pub struct SmtpProvider {
    transport: AsyncSmtpTransport<Tokio1Executor>,
}

impl SmtpProvider {
    pub fn new(config: &SmtpConfig) -> Result<Self, EmailError> {
        let tls = if config.use_tls {
            let parameters = TlsParameters::new(config.host.clone())
                .map_err(|e| EmailError::ConfigError(e.to_string()))?;
            if config.port == IMPLICIT_TLS_PORT {
                Tls::Wrapper(parameters)
            } else {
                // Fails if the server doesn't offer STARTTLS, rather than
                // going on without encryption.
                Tls::Required(parameters)
            }
        } else {
            Tls::None
        };

        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host)
            .port(config.port)
            .tls(tls)
            .timeout(Some(EmailProviderType::Smtp.default_timeout()));

        if let (Some(username), Some(password)) = (&config.username, &config.password) {
            if !config.use_tls {
                return Err(EmailError::InvalidConfiguration(
                    "SMTP username and password need use_tls = true".to_string(),
                ));
            }
            builder = builder.credentials(Credentials::new(username.clone(), password.clone()));
        }

        Ok(Self {
            transport: builder.build(),
        })
    }
}

fn parse_mailbox(address: &str) -> Result<Mailbox, EmailError> {
    address
        .parse()
        .map_err(|e| EmailError::InvalidEmail(format!("{address}: {e}")))
}

fn build_message(message: EmailMessage) -> Result<Message, EmailError> {
    let mut builder = Message::builder()
        .from(parse_mailbox(&message.from)?)
        // Generates one. Some receivers take mail without it for spam.
        .message_id(None)
        .subject(message.subject);
    for to in &message.to {
        builder = builder.to(parse_mailbox(to)?);
    }
    if let Some(reply_to) = &message.reply_to {
        builder = builder.reply_to(parse_mailbox(reply_to)?);
    }

    match message.body {
        EmailBody::Text(text) => builder.singlepart(SinglePart::plain(text)),
        EmailBody::Html(html) => builder.singlepart(SinglePart::html(html)),
        EmailBody::Both { text, html } => {
            builder.multipart(MultiPart::alternative_plain_html(text, html))
        }
    }
    .map_err(|e| EmailError::ProviderError(e.to_string()))
}

#[async_trait]
impl EmailProvider for SmtpProvider {
    async fn send_email(&self, message: EmailMessage) -> Result<(), EmailError> {
        debug!("Sending email via SMTP to: {:?}", message.to);

        match self.transport.send(build_message(message)?).await {
            Ok(response) => {
                debug!("Email accepted by SMTP server: {:?}", response);
                Ok(())
            }
            Err(e) => {
                error!("Failed to send email via SMTP: {}", e);
                Err(EmailError::ProviderError(e.to_string()))
            }
        }
    }

    fn name(&self) -> &str {
        "SMTP"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    fn config(port: u16) -> SmtpConfig {
        SmtpConfig {
            host: "127.0.0.1".to_string(),
            port,
            username: None,
            password: None,
            use_tls: false,
        }
    }

    fn message() -> EmailMessage {
        EmailMessage::new("ann@example.org", "Photos <photos@example.org>", "Login")
            .with_both("plain body", "<p>html body</p>")
            .with_reply_to("help@example.org")
    }

    /// A mail server for one message, which offers no STARTTLS. Returns its
    /// port and everything the client sent.
    async fn mail_server(rcpt_reply: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut lines = BufReader::new(reader).lines();
            let mut received = String::new();
            let mut in_data = false;
            writer.write_all(b"220 test\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                received.push_str(&line);
                received.push('\n');
                let reply = match line.split(' ').next().unwrap() {
                    "." if in_data => {
                        in_data = false;
                        "250 queued"
                    }
                    _ if in_data => continue,
                    "DATA" => {
                        in_data = true;
                        "354 go on"
                    }
                    "RCPT" => rcpt_reply,
                    "QUIT" => "221 bye",
                    _ => "250 ok",
                };
                let reply = format!("{reply}\r\n");
                if writer.write_all(reply.as_bytes()).await.is_err() {
                    break;
                }
            }
            received
        });
        (port, received)
    }

    #[tokio::test]
    async fn test_sends_message() {
        let (port, received) = mail_server("250 ok").await;
        let provider = SmtpProvider::new(&config(port)).unwrap();
        provider.send_email(message()).await.unwrap();
        drop(provider);

        let received = received.await.unwrap();
        for expected in [
            "MAIL FROM:<photos@example.org>",
            "RCPT TO:<ann@example.org>",
            "From: Photos <photos@example.org>",
            "Reply-To: help@example.org",
            "Subject: Login",
            "Message-ID: <",
            "Content-Type: multipart/alternative;",
            "plain body",
            "<p>html body</p>",
        ] {
            assert!(received.contains(expected), "{expected:?} in {received}");
        }
    }

    #[tokio::test]
    async fn test_reports_refused_recipient() {
        let (port, _received) = mail_server("550 no such user").await;
        let provider = SmtpProvider::new(&config(port)).unwrap();
        let error = provider.send_email(message()).await.unwrap_err();
        assert!(matches!(error, EmailError::ProviderError(_)), "{error}");
    }

    #[tokio::test]
    async fn test_use_tls_never_sends_unencrypted() {
        let (port, received) = mail_server("250 ok").await;
        let provider = SmtpProvider::new(&SmtpConfig {
            use_tls: true,
            username: Some("user".to_string()),
            password: Some("secret".to_string()),
            ..config(port)
        })
        .unwrap();
        assert!(provider.send_email(message()).await.is_err());
        drop(provider);

        let received = received.await.unwrap();
        assert!(!received.contains("AUTH"), "{received}");
        assert!(!received.contains("MAIL FROM"), "{received}");
    }

    #[test]
    fn test_password_needs_tls() {
        let result = SmtpProvider::new(&SmtpConfig {
            username: Some("user".to_string()),
            password: Some("secret".to_string()),
            ..config(25)
        });
        assert!(matches!(result, Err(EmailError::InvalidConfiguration(_))));
    }

    #[test]
    fn test_punctuation_in_from_name() {
        for name in [
            "Foo, Inc.",
            "Photos: Ann (test)",
            r#"The "Best" \ Photos"#,
            "J. <Smith>; [a@b]",
            "Zoë, Photos",
        ] {
            let site = crate::SiteEmailConfig {
                from_address: "photos@example.org".to_string(),
                from_name: Some(name.to_string()),
                reply_to: None,
            };
            let from = parse_mailbox(&site.format_from()).unwrap();
            assert_eq!(from.name.as_deref(), Some(name));
            assert_eq!(from.email.to_string(), "photos@example.org");
        }
    }

    #[test]
    fn test_invalid_address() {
        let message = EmailMessage::new("nobody", "photos@example.org", "Login");
        assert!(matches!(
            build_message(message),
            Err(EmailError::InvalidEmail(_))
        ));
    }
}
