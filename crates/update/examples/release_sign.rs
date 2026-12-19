//! Release signing tool: generate the Ed25519 release key, sign `SHA256SUMS`, verify a signature.
//! Pure Rust (ring), no OpenSSL. Used by `tools/release/sign.sh` and the release workflow.
//!
//!   release_sign keygen --out <private-key.pem>        write a new key (mode 600, never overwrites)
//!                                                      and print its PUBLIC key (base64)
//!   release_sign pubkey --key <private-key.pem>        print the public key (base64)
//!   release_sign sign   --key <pem> --in SHA256SUMS --out SHA256SUMS.sig
//!   release_sign sign   --key-env RELEASE_SIGNING_KEY --in SHA256SUMS --out SHA256SUMS.sig
//!   release_sign verify --trusted|--pubkey <base64> --in SHA256SUMS --sig SHA256SUMS.sig
//!
//! The private key is PKCS#8 PEM. It is never printed. The signature file is the base64 of the
//! 64-byte Ed25519 signature over the exact bytes of SHA256SUMS, plus a newline.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use update::b64;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn die(msg: &str) -> ! {
    eprintln!("release_sign: {msg}");
    std::process::exit(2);
}

fn load_key(args: &[String]) -> Ed25519KeyPair {
    let pem = if let Some(var) = arg(args, "--key-env") {
        std::env::var(&var).unwrap_or_else(|_| die(&format!("environment variable {var} is not set")))
    } else if let Some(path) = arg(args, "--key") {
        std::fs::read_to_string(&path).unwrap_or_else(|e| die(&format!("cannot read the key file: {e}")))
    } else {
        die("--key <file> or --key-env <variable> is required")
    };
    let der = b64::pem_decode("PRIVATE KEY", &pem).unwrap_or_else(|| die("the key is not a PKCS#8 PEM private key"));
    Ed25519KeyPair::from_pkcs8(&der).unwrap_or_else(|_| die("the key is not an Ed25519 PKCS#8 key"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let out = arg(&args, "--out").unwrap_or_else(|| die("--out <file> is required"));
            let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap_or_else(|_| die("the system random generator failed"));
            let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap_or_else(|_| die("internal error: generated key rejected"));
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&out)
                .unwrap_or_else(|e| die(&format!("cannot create {out} (it must not exist): {e}")));
            f.write_all(b64::pem_encode("PRIVATE KEY", doc.as_ref()).as_bytes()).unwrap_or_else(|e| die(&format!("write failed: {e}")));
            f.sync_all().ok();
            println!("{}", b64::encode(pair.public_key().as_ref()));
        }
        Some("pubkey") => println!("{}", b64::encode(load_key(&args).public_key().as_ref())),
        Some("sign") => {
            let key = load_key(&args);
            let input = arg(&args, "--in").unwrap_or_else(|| die("--in <file> is required"));
            let out = arg(&args, "--out").unwrap_or_else(|| die("--out <file> is required"));
            let data = std::fs::read(&input).unwrap_or_else(|e| die(&format!("cannot read {input}: {e}")));
            if data.is_empty() {
                die("refusing to sign an empty file");
            }
            let sig = key.sign(&data);
            std::fs::write(&out, format!("{}\n", b64::encode(sig.as_ref()))).unwrap_or_else(|e| die(&format!("cannot write {out}: {e}")));
            // Check our own work against the public half before anyone relies on it.
            if UnparsedPublicKey::new(&ED25519, key.public_key().as_ref()).verify(&data, sig.as_ref()).is_err() {
                die("internal error: the new signature does not verify");
            }
            eprintln!("signed {input} -> {out} (public key {})", b64::encode(key.public_key().as_ref()));
        }
        Some("verify") => {
            let keys = if args.iter().any(|a| a == "--trusted") {
                update::config::parse_keys(update::config::PUBLIC_KEYS).into_iter().map(|k| k.to_vec()).collect::<Vec<_>>()
            } else {
                vec![arg(&args, "--pubkey").and_then(|p| b64::decode(&p)).unwrap_or_else(|| die("--trusted or --pubkey <base64> is required"))]
            };
            let input = arg(&args, "--in").unwrap_or_else(|| die("--in <file> is required"));
            let sigf = arg(&args, "--sig").unwrap_or_else(|| die("--sig <file> is required"));
            let data = std::fs::read(&input).unwrap_or_else(|e| die(&format!("cannot read {input}: {e}")));
            let sig = std::fs::read_to_string(&sigf).ok().and_then(|s| b64::decode(s.trim_end())).unwrap_or_else(|| die("the signature file is not base64"));
            if keys.iter().any(|pk| UnparsedPublicKey::new(&ED25519, pk).verify(&data, &sig).is_ok()) {
                println!("signature OK");
            } else {
                eprintln!("signature INVALID");
                std::process::exit(1);
            }
        }
        _ => die("usage: release_sign keygen|pubkey|sign|verify (see the file header)"),
    }
}
