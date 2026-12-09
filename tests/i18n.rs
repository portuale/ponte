//! P51: the English catalogue is complete and the pages follow the language
//! chosen with `?lang=`, the `lang` cookie or `Accept-Language`.

use std::path::Path;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Literal first arguments of `t(` / `tf(` calls in `text` (Rust, askama, JS).
fn keys_in(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let rest = &text[i..];
        let start = if rest.starts_with("tf(") || rest.starts_with("tn(") {
            Some(3)
        } else if rest.starts_with("t(") {
            Some(2)
        } else {
            None
        };
        let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if let (Some(n), true) = (start, prev_ok) {
            let mut j = i + n;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                let q = b[j];
                let mut s = String::new();
                let mut k = j + 1;
                while k < b.len() && b[k] != q {
                    if b[k] == b'\\' && k + 1 < b.len() {
                        k += 1;
                        s.push(match b[k] {
                            b'n' => '\n',
                            b't' => '\t',
                            c => c as char,
                        });
                    } else {
                        let ch = text[k..].chars().next().unwrap();
                        s.push(ch);
                        k += ch.len_utf8() - 1;
                    }
                    k += 1;
                }
                out.push(s);
            }
            i += n;
        } else {
            i += 1;
        }
    }
    out
}

fn files(dir: &Path, ext: &str, acc: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, ext, acc);
        } else if p.extension().is_some_and(|x| x == ext) {
            acc.push(p);
        }
    }
}

#[test]
fn catalogue_matches_the_keys_used_in_the_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut all = Vec::new();
    files(&root.join("templates"), "html", &mut all);
    files(&root.join("src"), "rs", &mut all);
    for js in ["ponte.js", "depgraph.js"] {
        all.push(root.join("static").join(js));
    }
    let mut used = std::collections::BTreeSet::new();
    for f in all {
        if f.ends_with("src/i18n.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for k in keys_in(&text) {
            used.insert(k);
        }
    }
    use ponte_daemon::i18n::{Lang, catalogue_ids, msg_id, script_catalogue};
    let want: std::collections::BTreeMap<String, &String> =
        used.iter().map(|k| (msg_id(k), k)).collect();
    for (code, _) in Lang::all().into_iter().filter(|(c, _)| *c != "it") {
        let have: std::collections::BTreeSet<String> = catalogue_ids(code).into_iter().collect();
        let missing: Vec<_> = want
            .iter()
            .filter(|(id, _)| !have.contains(*id))
            .map(|(_, k)| k)
            .collect();
        let stale: Vec<_> = have.iter().filter(|id| !want.contains_key(*id)).collect();
        assert!(
            missing.is_empty(),
            "{code}: texts without translation: {missing:#?}"
        );
        assert!(stale.is_empty(), "{code}: messages never used: {stale:#?}");
        let cat = script_catalogue(Lang::parse(code).unwrap());
        for (id, it) in &want {
            let v = &cat[id];
            assert!(!v.trim().is_empty(), "{code}: empty translation for {it:?}");
            for n in 0..4 {
                let ph = format!("{{{n}}}");
                assert_eq!(
                    it.contains(&ph),
                    v.contains(&ph),
                    "{code}: placeholder {ph} differs in {it:?}"
                );
            }
        }
    }
}

async fn boot() -> String {
    let config = Config {
        listen: "127.0.0.1:0".to_owned(),
        portuale_bin: "/nonexistent-portuale-bin".to_owned(),
        sestante_bin: "/nonexistent-sestante-bin".to_owned(),
        max_jobs: 1,
        job_dir: std::env::temp_dir()
            .join("ponte-test-jobs-i18n")
            .to_string_lossy()
            .into_owned(),
        world_file: "/nonexistent-world".into(),
        use_file: "/nonexistent-package.use".into(),
        keywords_file: "/nonexistent-package.keywords".into(),
        mask_file: "/nonexistent-package.mask".into(),
        unmask_file: "/nonexistent-package.unmask".into(),
        package_env_file: "/nonexistent-package.env".into(),
        env_dir: "/nonexistent-env".into(),
        make_conf: "/nonexistent-make.conf".into(),
        make_profile: "/nonexistent-make.profile".into(),
        log_dir: "/nonexistent-log-dir".into(),
        clients_file: "/nonexistent-clients.json".into(),
        pkgdir: None,
    };
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app(AppState::new(config, jobs)))
            .await
            .unwrap();
    });
    format!("{addr}")
}

/// Raw `GET`; returns the whole response (head and body).
async fn get(addr: &str, path: &str, extra: &str) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{extra}\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
async fn pages_follow_the_requested_language() {
    let addr = boot().await;
    for page in [
        "/discover",
        "/installed",
        "/updates",
        "/queue",
        "/tools",
        "/graph",
    ] {
        let it = get(&addr, page, "").await;
        assert!(it.contains("<html lang=\"it\">"), "{page}: {it}");
        assert!(it.contains("Aggiornamenti"), "{page} in italian");

        let en = get(&addr, &format!("{page}?lang=en"), "").await;
        assert!(en.contains("<html lang=\"en\">"), "{page} en");
        assert!(
            en.to_lowercase().contains("set-cookie: lang=en"),
            "{page} cookie"
        );
        assert!(
            !en.contains("Aggiornamenti"),
            "{page}: italian left in the sidebar"
        );

        let cookie = get(&addr, page, "Cookie: lang=en\r\n").await;
        assert!(cookie.contains("<html lang=\"en\">"), "{page} cookie");
        let accept = get(&addr, page, "Accept-Language: en-GB,en;q=0.8\r\n").await;
        assert!(
            accept.contains("<html lang=\"en\">"),
            "{page} accept-language"
        );
        // An explicit choice beats the browser's.
        let q = get(&addr, &format!("{page}?lang=it"), "Cookie: lang=en\r\n").await;
        assert!(q.contains("<html lang=\"it\">"), "{page} query wins");
    }
}

#[test]
fn ids_agree_with_the_python_and_js_tools() {
    // Vectors computed by LLM/tools/i18n_lib.py; static/i18n.js has the same.
    assert_eq!(ponte_daemon::i18n::msg_id("Scopri"), "m2e85fe1a0f1999a9");
}

#[tokio::test]
async fn catalogue_is_served_to_the_scripts() {
    let addr = boot().await;
    let r = get(&addr, "/static/i18n.json?lang=en", "").await;
    assert!(r.contains("application/json"));
    assert!(r.contains(&ponte_daemon::i18n::msg_id("Scopri")), "{r}");
    let r = get(&addr, "/static/i18n.js", "").await;
    assert!(r.contains("export function t("));
}
