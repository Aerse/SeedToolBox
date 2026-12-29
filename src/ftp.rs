//! FTP and explicit FTPS: passive mode, with a second connection for transfers.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use futures::channel::oneshot;
use sha2::{Digest, Sha256};
use suppaftp::list::{File, ListParser, PosixPexQuery};
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream};
use suppaftp::types::FileType;
use tokio_rustls::rustls;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{DigitallySignedStruct, SignatureScheme};

use crate::hosts::{Host, reveal};
use crate::sftp::{Entry, Progress, copy};
use crate::ssh::{Note, Notes};

const TIMEOUT: Duration = Duration::from_secs(15);

/// Certificates the user accepted during this run, as "host:port|fingerprint".
static TRUSTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// A certificate the system does not trust, waiting for the user's decision.
#[derive(Debug, Clone)]
struct Rejected {
    key: String,
    details: String,
}

#[derive(Debug)]
struct Verifier {
    address: String,
    system: rustls_platform_verifier::Verifier,
    rejected: Mutex<Option<Rejected>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let checked =
            self.system
                .verify_server_cert(end_entity, intermediates, server_name, ocsp, now);
        let Err(error) = checked else {
            return checked;
        };
        let fingerprint: String = Sha256::digest(end_entity.as_ref())
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        let key = format!("{}|{fingerprint}", self.address);
        if TRUSTED.lock().is_ok_and(|trusted| trusted.contains(&key)) {
            return Ok(ServerCertVerified::assertion());
        }
        let names = x509_parser::parse_x509_certificate(end_entity.as_ref())
            .map(|(_, cert)| format!("颁发给：{}\n颁发者：{}\n", cert.subject(), cert.issuer()))
            .unwrap_or_default();
        if let Ok(mut rejected) = self.rejected.lock() {
            *rejected = Some(Rejected {
                key,
                details: format!("{names}指纹（SHA-256）：{fingerprint}"),
            });
        }
        Err(error)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}

/// File names and replies in the host's own character set.
#[derive(Debug)]
struct Charset(&'static encoding_rs::Encoding);

impl suppaftp::Encoding for Charset {
    fn decode(&self, bytes: &[u8]) -> String {
        self.0.decode_without_bom_handling(bytes).0.into_owned()
    }

    fn encode(&self, text: &str) -> std::io::Result<Vec<u8>> {
        let (bytes, _, lossy) = self.0.encode(text);
        if lossy {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "文件名无法用该主机的编码表示",
            ));
        }
        Ok(bytes.into_owned())
    }
}

pub struct Ftp {
    host: Host,
    password: String,
    tls: Option<(Arc<Verifier>, Arc<rustls::ClientConfig>)>,
    control: tokio::sync::Mutex<Option<AsyncRustlsFtpStream>>,
    /// Transfers get their own connection so browsing stays usable meanwhile.
    transfer: tokio::sync::Mutex<Option<AsyncRustlsFtpStream>>,
}

impl Ftp {
    /// Logs in, asking for a missing password and about an untrusted certificate.
    pub async fn connect(host: &Host, notes: &Notes) -> anyhow::Result<Self> {
        let mut password = reveal(&host.password);
        if host.user.is_empty() {
            password = "anonymous@".into();
        } else if password.is_empty() {
            let (reply, answer) = oneshot::channel();
            let _ = notes.unbounded_send(Note::Ask {
                title: format!("{}@{} 的密码：", host.user, host.host),
                secret: true,
                reply,
            });
            password = answer.await.ok().context("已取消")?;
        }
        let tls = if host.protocol == "ftps" {
            // Ring like the rest of the program; its deprecation is about post-quantum only.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let verifier = Arc::new(Verifier {
                address: format!("{}:{}", host.host, host.port),
                system: rustls_platform_verifier::Verifier::new(provider.clone())?,
                rejected: Mutex::default(),
            });
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()?
                .dangerous()
                .with_custom_certificate_verifier(verifier.clone())
                .with_no_client_auth();
            Some((verifier, Arc::new(config)))
        } else {
            None
        };
        let ftp = Self {
            host: host.clone(),
            password,
            tls,
            control: Default::default(),
            transfer: Default::default(),
        };
        let stream = match ftp.open().await {
            Ok(stream) => stream,
            Err(error) => {
                let rejected = ftp
                    .tls
                    .as_ref()
                    .and_then(|(v, _)| v.rejected.lock().ok().and_then(|mut r| r.take()));
                let Some(rejected) = rejected else {
                    return Err(error);
                };
                let (reply, answer) = oneshot::channel();
                let _ = notes.unbounded_send(Note::Confirm {
                    text: format!(
                        "{} 的证书没有通过校验（可能是自签名证书）。\n\n{}\n\n仍然连接吗？",
                        ftp.host.host, rejected.details
                    ),
                    reply,
                });
                if !answer.await.unwrap_or(false) {
                    bail!("已取消");
                }
                if let Ok(mut trusted) = TRUSTED.lock() {
                    trusted.insert(rejected.key);
                }
                ftp.open().await?
            }
        };
        *ftp.control.lock().await = Some(stream);
        Ok(ftp)
    }

    async fn open(&self) -> anyhow::Result<AsyncRustlsFtpStream> {
        let host = &self.host;
        let user = if host.user.is_empty() {
            "anonymous"
        } else {
            host.user.as_str()
        };
        let connect = async {
            let tcp = tokio::net::TcpStream::connect((host.host.as_str(), host.port)).await?;
            let ipv6 = tcp.peer_addr()?.is_ipv6();
            let mut stream = AsyncRustlsFtpStream::connect_with_stream(tcp).await?;
            if let Some(charset) = encoding_rs::Encoding::for_label(host.encoding.as_bytes()) {
                stream.set_encoding(Charset(charset)).await;
            }
            if let Some((_, config)) = &self.tls {
                let connector = tokio_rustls::TlsConnector::from(config.clone());
                stream = stream
                    .into_secure(AsyncRustlsConnector::from(connector), &host.host)
                    .await?;
            }
            stream.login(user, &self.password).await?;
            stream.transfer_type(FileType::Binary).await?;
            if ipv6 {
                stream.set_mode(suppaftp::Mode::ExtendedPassive);
            } else {
                // Servers behind NAT often announce their private address.
                stream.set_passive_nat_workaround(true);
            }
            anyhow::Ok(stream)
        };
        tokio::time::timeout(TIMEOUT, connect)
            .await
            .context("连接超时")?
    }

    /// The connection in `slot`, opened again if the server dropped it while idle.
    async fn live<'a>(
        &self,
        slot: &'a mut Option<AsyncRustlsFtpStream>,
    ) -> anyhow::Result<&'a mut AsyncRustlsFtpStream> {
        if let Some(stream) = slot.as_mut()
            && !matches!(
                tokio::time::timeout(TIMEOUT, stream.noop()).await,
                Ok(Ok(()))
            )
        {
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(self.open().await?);
        }
        slot.as_mut().context("未连接")
    }

    pub async fn home(&self) -> anyhow::Result<String> {
        let mut slot = self.control.lock().await;
        Ok(self.live(&mut slot).await?.pwd().await?)
    }

    pub async fn list(&self, path: &str) -> anyhow::Result<Vec<Entry>> {
        let mut slot = self.control.lock().await;
        let stream = self.live(&mut slot).await?;
        stream.cwd(path).await?;
        let (lines, machine) = match stream.mlsd(None).await {
            Ok(lines) => (lines, true),
            // Old servers only know LIST.
            Err(suppaftp::FtpError::UnexpectedResponse(_)) => {
                (stream.list(Some("-a")).await?, false)
            }
            Err(error) => return Err(error.into()),
        };
        Ok(lines.iter().filter_map(|l| parse(l, machine)).collect())
    }

    pub async fn create_dir(&self, path: &str) -> anyhow::Result<()> {
        let mut slot = self.control.lock().await;
        Ok(self.live(&mut slot).await?.mkdir(path).await?)
    }

    /// The caller checks that the file does not exist yet.
    pub async fn create_file(&self, path: &str) -> anyhow::Result<()> {
        let mut slot = self.control.lock().await;
        let mut empty: &[u8] = &[];
        self.live(&mut slot)
            .await?
            .put_file(path, &mut empty)
            .await?;
        Ok(())
    }

    pub async fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        let mut slot = self.control.lock().await;
        Ok(self.live(&mut slot).await?.rename(from, to).await?)
    }

    pub async fn chmod(&self, path: &str, mode: u32) -> anyhow::Result<()> {
        let mut slot = self.control.lock().await;
        let command = format!("CHMOD {mode:o} {path}");
        let reply = self.live(&mut slot).await?.site(command).await?;
        if reply.status.code() >= 300 {
            bail!("服务器拒绝修改权限");
        }
        Ok(())
    }

    pub async fn remove_file(&self, path: &str) -> anyhow::Result<()> {
        let mut slot = self.control.lock().await;
        Ok(self.live(&mut slot).await?.rm(path).await?)
    }

    pub async fn remove_dir(&self, path: &str) -> anyhow::Result<()> {
        let mut slot = self.control.lock().await;
        let stream = self.live(&mut slot).await?;
        // Some servers refuse to delete the folder they are in.
        stream.cwd("/").await?;
        Ok(stream.rmdir(path).await?)
    }

    pub async fn get(&self, remote: &str, local: &Path, progress: &Progress) -> anyhow::Result<()> {
        let mut slot = self.transfer.lock().await;
        let done = async {
            let stream = self.live(&mut slot).await?;
            let mut source = stream.retr_as_stream(remote).await?;
            let mut target = tokio::fs::File::create(local)
                .await
                .with_context(|| format!("无法写入 {}", local.display()))?;
            copy(&mut source, &mut target, progress).await?;
            source.finish().await?;
            anyhow::Ok(())
        }
        .await;
        // A transfer that broke off leaves replies unread; start over next time.
        if done.is_err() {
            *slot = None;
        }
        done
    }

    pub async fn put(&self, local: &Path, remote: &str, progress: &Progress) -> anyhow::Result<()> {
        let mut slot = self.transfer.lock().await;
        let done = async {
            let mut source = tokio::fs::File::open(local).await?;
            let stream = self.live(&mut slot).await?;
            let mut target = stream.put_with_stream(remote).await?;
            copy(&mut source, &mut target, progress).await?;
            target.finish().await?;
            anyhow::Ok(())
        }
        .await;
        if done.is_err() {
            *slot = None;
        }
        done
    }
}

/// One line of an MLSD or LIST reply; "." and ".." are left out.
fn parse(line: &str, machine: bool) -> Option<Entry> {
    let file: File = if machine {
        let facts = line.split(' ').next()?.to_ascii_lowercase();
        if facts.contains("type=cdir") || facts.contains("type=pdir") {
            return None;
        }
        ListParser::parse_mlsd(line).ok()?
    } else {
        ListParser::parse_posix(line)
            .or_else(|_| ListParser::parse_dos(line))
            .ok()?
    };
    if file.name() == "." || file.name() == ".." {
        return None;
    }
    let bit = |ok: bool, value: u32| if ok { value } else { 0 };
    let mode = [
        (PosixPexQuery::Owner, 6),
        (PosixPexQuery::Group, 3),
        (PosixPexQuery::Others, 0),
    ]
    .into_iter()
    .map(|(who, shift)| {
        (bit(file.can_read(who), 4) | bit(file.can_write(who), 2) | bit(file.can_execute(who), 1))
            << shift
    })
    .sum();
    Some(Entry {
        name: file.name().to_string(),
        dir: file.is_directory(),
        link: file.is_symlink(),
        size: file.size() as u64,
        modified: file
            .modified()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32),
        mode,
    })
}

#[cfg(test)]
#[path = "ftp_test.rs"]
mod tests;
