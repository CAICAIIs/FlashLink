// SPDX-License-Identifier: GPL-3.0-only
mod paired;
mod rooms;
mod transport;
mod turn;

use std::{env, fs, io, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
use tokio_rustls::{
    rustls::{
        pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
        ServerConfig,
    },
    TlsAcceptor,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let mut addr = String::from("0.0.0.0:8443");
    let (mut cert, mut key, mut token_file) = (None, None, None);
    let mut turn = turn::Options::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if matches!(arg.as_str(), "-h" | "--help") {
            println!("wan-coordinator --https HOST:PORT --cert CERT.pem --key KEY.pem [--token-file FILE] [--turn-host HOST --turn-secret-file FILE [--turn-port PORT] [--turn-hosts-file FILE] [--turn-start-kbps 500..150000] [--turn-relay-only true|false]]");
            return Ok(());
        }
        let value = args.next().ok_or("missing option value")?;
        match arg.as_str() {
            "-https" | "--https" => addr = value,
            "-cert" | "--cert" => cert = Some(PathBuf::from(value)),
            "-key" | "--key" => key = Some(PathBuf::from(value)),
            "-token-file" | "--token-file" => token_file = Some(PathBuf::from(value)),
            "--turn-host" => turn.host = Some(value),
            "--turn-secret-file" => turn.secret_file = Some(value.into()),
            "--turn-hosts-file" => turn.hosts_file = Some(value.into()),
            "--turn-port" => turn.port = Some(value.parse()?),
            "--turn-start-kbps" => turn.start_kbps = Some(turn::parse_start_kbps(&value)?),
            "--turn-relay-only" => turn.relay_only = value.parse()?,
            _ => return Err(format!("unknown option {arg}").into()),
        }
    }
    let token = match (token_file, env::var("FLASHLINK_PROBE_TOKEN").ok()) {
        (Some(path), None) => Some(fs::read_to_string(path)?),
        (None, value) => value,
        _ => return Err("supply only one of token file and FLASHLINK_PROBE_TOKEN".into()),
    };
    let token = token.as_deref().map(str::trim);
    if token.is_some_and(|s| !rooms::lower_hex(s, 64)) {
        return Err("a 32-byte random token in lowercase hex is required".into());
    }
    let chain = CertificateDer::pem_file_iter(cert.ok_or("--cert is required")?)?
        .collect::<Result<Vec<_>, _>>()?;
    let private_key = PrivateKeyDer::from_pem_file(key.ok_or("--key is required")?)?;
    let tls = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(chain, private_key)?;
    // Support the prototype's existing ":8443" wildcard spelling.
    if addr.starts_with(':') {
        addr = format!("0.0.0.0{addr}");
    }
    let listener = TcpListener::bind(&addr).await?;
    eprintln!("HTTPS coordinator listening on {}", listener.local_addr()?);
    let service = Arc::new(rooms::Coordinator::with_turn(token, turn.load()?));
    transport::serve(listener, TlsAcceptor::from(Arc::new(tls)), service)
        .await
        .map_err(io::Error::into)
}
