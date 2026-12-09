//! Catalog pages: Scopri detail panel, package page, Installati table.
//! Uses fake `sestante`/`portuale` shell scripts so eix and pretend data
//! are deterministic. `PONTE_EIX_CACHE` is process-global but set to the
//! same scratch file by every test in this file.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const EIX: &str = r#"{"category":"app-shells","name":"bash","description":"Bourne-Again SHell","homepage":"https://example.org/bash","licenses":"GPL-3","versions":[{"version":"5.1","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"5.2","slot":"0","keywords":"amd64","repo":"gentoo","masked":false}],"installed":[{"version":"5.1","slot":"0"}]}"#;
const EIX_TESTING: &str = r#"{"category":"app-misc","name":"edge","description":"Edge","versions":[{"version":"1.0","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"1.1","slot":"0","keywords":"~amd64","repo":"gentoo","masked":false},{"version":"1.2","slot":"0","keywords":"amd64","repo":"gentoo","masked":true}],"installed":[{"version":"1.0","slot":"0"}]}"#;
const EIX_SLOTS: &str = r#"{"category":"dev-lang","name":"ruby","description":"Ruby","versions":[{"version":"3.2.1","slot":"3.2","keywords":"amd64","repo":"gentoo","masked":false},{"version":"3.2.2","slot":"3.2","keywords":"amd64","repo":"gentoo","masked":false},{"version":"3.3.0","slot":"3.3","keywords":"amd64","repo":"gentoo","masked":false}],"installed":[{"version":"3.2.1","slot":"3.2"},{"version":"3.3.0","slot":"3.3"}]}"#;
const EIX_PY: &str = r#"{"category":"dev-lang","name":"python","description":"Python","homepage":"https://example.org/py","licenses":"PSF","versions":[{"version":"3.11.9","slot":"3.11","keywords":"amd64","repo":"gentoo","masked":false},{"version":"3.12.4","slot":"3.12","keywords":"amd64","repo":"guru","masked":false}],"installed":[{"version":"3.11.9","slot":"3.11"},{"version":"3.12.4","slot":"3.12"}]}"#;
const EIX_KW: &str = r#"{"category":"app-misc","name":"kwtest","description":"K","versions":[{"version":"1.0","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"1.1","slot":"0","keywords":"~amd64","repo":"gentoo","masked":false}],"installed":[{"version":"1.0","slot":"0"}]}"#;
const EIX_UNMASK: &str = r#"{"category":"app-misc","name":"unmtest","description":"U","versions":[{"version":"1.0","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"1.1","slot":"0","keywords":"amd64","repo":"gentoo","masked":true}],"installed":[{"version":"1.0","slot":"0"}]}"#;
const EIX_MASK: &str = r#"{"category":"app-misc","name":"msktest","description":"M","versions":[{"version":"1.0","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"1.1","slot":"0","keywords":"amd64","repo":"gentoo","masked":false}],"installed":[{"version":"1.0","slot":"0"}]}"#;
const EIX_ENV: &str = r#"{"category":"app-misc","name":"envtest","description":"E","versions":[{"version":"1.0","slot":"0","keywords":"amd64","repo":"gentoo","masked":false},{"version":"1.1","slot":"0","keywords":"~amd64","repo":"gentoo","masked":false}],"installed":[{"version":"1.0","slot":"0"}]}"#;
const PRETEND: &str = r#"{"entries":[{"category":"app-shells","package":"bash","outcome":"upgrade","version":"5.2","from_version":"5.1"}]}"#;

struct Dirs {
    dir: PathBuf,
}

fn dirs() -> &'static Dirs {
    static D: OnceLock<Dirs> = OnceLock::new();
    D.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("ponte-catalog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("portage.eix"), "x").unwrap();
        std::fs::write(dir.join("eix.json"), format!("{EIX}\n{EIX_PY}\n")).unwrap();
        std::fs::write(dir.join("edge.json"), format!("{EIX_TESTING}\n")).unwrap();
        for (f, d) in [("kwtest", EIX_KW), ("unmtest", EIX_UNMASK), ("msktest", EIX_MASK)] {
            std::fs::write(dir.join(format!("{f}.json")), format!("{d}\n")).unwrap();
        }
        std::fs::write(dir.join("envtest.json"), format!("{EIX_ENV}\n")).unwrap();
        std::fs::create_dir_all(dir.join("env")).unwrap();
        std::fs::write(dir.join("env/testing"), "ACCEPT_KEYWORDS=\"~amd64\"\n").unwrap();
        std::fs::write(dir.join("package.env"), "app-misc/env* testing\n").unwrap();
        std::fs::write(dir.join("package.keywords"), "# test\napp-misc/kwtest\n").unwrap();
        std::fs::write(dir.join("package.unmask"), "=app-misc/unmtest-1.1\n").unwrap();
        std::fs::write(dir.join("package.mask"), ">=app-misc/msktest-1.1\n").unwrap();
        std::fs::write(dir.join("ruby.json"), format!("{EIX_SLOTS}\n")).unwrap();
        std::fs::write(dir.join("pretend.json"), format!("{PRETEND}\n")).unwrap();
        std::fs::write(dir.join("world"), "app-shells/bash\n").unwrap();
        std::fs::write(dir.join("qlist.txt"), "app-shells/bash-5.1:0::gentoo\ndev-lang/python-3.11.9:3.11::gentoo\ndev-lang/python-3.12.4:3.12::guru\n").unwrap();
        std::fs::write(
            dir.join("qlop.txt"),
            "2025-02-22T22:46:56 >>> app-shells/bash-5.1\n2026-09-20T09:39:05 >>> app-shells/bash-5.1\n",
        )
        .unwrap();
        std::fs::write(dir.join("package.use"), "app-shells/bash net -nls\n").unwrap();
        for (name, data) in [("sestante", "eix.json"), ("portuale", "pretend.json")] {
            let p = dir.join(name);
            std::fs::write(
                &p,
                format!(
                    "#!/bin/sh\ncase \"$1\" in\n qlist) cat '{d}/qlist.txt';;\n qlop) cat '{d}/qlop.txt';;\n eix) case \"$*\" in *edge*) cat '{d}/edge.json';; *kwtest*) cat '{d}/kwtest.json';; *envtest*) cat '{d}/envtest.json';; *unmtest*) cat '{d}/unmtest.json';; *msktest*) cat '{d}/msktest.json';; *ruby*) cat '{d}/ruby.json';; *) cat '{f}';; esac;;\n portageq) case \"$3\" in ARCH) echo amd64;; ACCEPT_KEYWORDS) echo amd64;; *) cat '{f}';; esac;;\n *) cat '{f}';;\nesac\n",
                    f = dir.join(data).display(),
                    d = dir.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // SAFETY: same value from every test, set before any server starts.
        unsafe { std::env::set_var("PONTE_EIX_CACHE", dir.join("portage.eix")) };
        Dirs { dir }
    })
}

async fn boot() -> String {
    let d = dirs();
    let config = Config {
        listen: "127.0.0.1:0".to_owned(),
        portuale_bin: d.dir.join("portuale").to_string_lossy().into_owned(),
        sestante_bin: d.dir.join("sestante").to_string_lossy().into_owned(),
        max_jobs: 1,
        job_dir: d.dir.join("jobs").to_string_lossy().into_owned(),
        world_file: d.dir.join("world"),
        use_file: d.dir.join("package.use"),
        keywords_file: d.dir.join("package.keywords"),
        mask_file: d.dir.join("package.mask"),
        unmask_file: d.dir.join("package.unmask"),
        package_env_file: d.dir.join("package.env"),
        env_dir: d.dir.join("env"),
        make_conf: d.dir.join("make.conf"),
        make_profile: d.dir.join("make.profile"),
        log_dir: std::path::PathBuf::from("/nonexistent-log-dir"),
        clients_file: d.dir.join("clients.json"),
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

async fn get(host: &str, path: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

#[tokio::test]
async fn discover_results_and_detail_panel() {
    let h = boot().await;
    let (st, html) = get(&h, "/discover?q=bash").await;
    assert_eq!(st, 200);
    assert!(html.contains("href=\"/packages/app-shells/bash\""));
    assert!(html.contains("Aggiornabile"), "{html}");
    assert!(html.contains("title=\"slot 0: 5.1 → 5.2\""), "{html}");
    assert!(html.contains("id=\"detail\""));
    assert!(html.contains("richiede portuale-agent"));
    let (_, d) = get(&h, "/fragments/package-detail?cp=app-shells/bash").await;
    assert!(d.contains("emerge --pretend"));
    assert!(d.contains("U  app-shells/bash  5.1 → 5.2"), "{d}");
    assert!(d.contains("action=\"/api/v1/operations/install\""));
    assert!(d.contains("action=\"/api/v1/operations/remove\""));
    assert!(d.contains("href=\"/packages/app-shells/bash\""));
}

#[tokio::test]
async fn package_page_shows_versions_use_and_euse() {
    let h = boot().await;
    let (st, html) = get(&h, "/packages/app-shells/bash").await;
    assert_eq!(st, 200);
    assert!(html.contains("<h1>app-shells/bash</h1>"));
    assert!(html.contains("Versioni"));
    assert!(html.contains("stabile"));
    assert!(html.contains("Aggiorna"));
    assert!(html.contains("USE flag"));
    assert!(html.contains("nessuna modifica"));
    assert!(html.contains("action=\"/api/v1/operations/remove\""));
    assert!(html.contains("action=\"/api/v1/config/use\""));
    let (_, html) = get(&h, "/packages/app-shells/bash?use=net+-nls").await;
    assert!(
        html.contains("sestante euse -E net -p app-shells/bash"),
        "{html}"
    );
    assert!(html.contains("sestante euse -D nls -p app-shells/bash"));
    let (_, html) = get(&h, "/packages/app-shells/bash?use=%3Bbad").await;
    assert!(html.contains("flag non valida"));
}

#[tokio::test]
async fn installed_has_select_all_and_group_actions() {
    let h = boot().await;
    let (st, html) = get(&h, "/installed").await;
    assert_eq!(st, 200);
    assert!(html.contains("id=\"sel-all\""));
    assert!(html.contains("class=\"sel-one\" value=\"app-shells/bash\""));
    assert!(html.contains("data-act=\"remove\""));
    assert!(html.contains("/api/v1/operations/remove"));
    assert!(html.contains("badge w"), "world badge: {html}");
    assert!(html.contains("method=\"post\""), "per-row no-JS form");
}

#[tokio::test]
async fn installed_shows_slot_repo_and_last_merge_date() {
    let h = boot().await;
    let (_, html) = get(&h, "/fragments/installed-rows").await;
    for head in ["Slot", "Repo", "Installato"] {
        let (_, page) = get(&h, "/installed").await;
        assert!(page.contains(&format!("<th>{head}</th>")), "{head}");
    }
    assert!(
        html.contains("<td class=\"mono small\">0</td>"),
        "slot: {html}"
    );
    assert!(
        html.contains("<td class=\"small\">gentoo</td>"),
        "repo: {html}"
    );
    // The last merge wins, formatted like the rest of the UI.
    assert!(html.contains("2026-09-20 09:39 UTC"), "date: {html}");
    assert!(!html.contains("2025-02-22"), "{html}");
}

#[tokio::test]
async fn installed_lists_each_slot_of_a_package_on_its_own_row() {
    let h = boot().await;
    let (_, html) = get(&h, "/fragments/installed-rows").await;
    // Two rows for python, each with its own slot and repo.
    assert_eq!(
        html.matches("href=\"/packages/dev-lang/python\"").count(),
        2,
        "{html}"
    );
    for (ver, slot, repo) in [("3.11.9", "3.11", "gentoo"), ("3.12.4", "3.12", "guru")] {
        let row = html
            .split("<tr>")
            .find(|r| r.contains(&format!(">{ver}</td>")))
            .unwrap_or_else(|| panic!("no row for {ver}: {html}"));
        assert!(row.contains(&format!(">{slot}</td>")), "{row}");
        assert!(row.contains(&format!(">{repo}</td>")), "{row}");
    }
    // Selection box and Rimuovi only once per package.
    assert_eq!(
        html.matches("value=\"dev-lang/python\"").count(),
        2,
        "{html}"
    );
}

#[tokio::test]
async fn upgradable_badge_follows_slots_masks_and_keywords() {
    let h = boot().await;
    // Only ~amd64 / masked newer versions: installed, not upgradable.
    let (_, html) = get(&h, "/fragments/search-rows?q=edge").await;
    assert!(
        html.contains("Installato") && !html.contains("Aggiornabile"),
        "{html}"
    );
    // Per slot: 3.2.1 -> 3.2.2 only; slot 3.3 is current.
    let (_, html) = get(&h, "/fragments/search-rows?q=ruby").await;
    assert!(html.contains("title=\"slot 3.2: 3.2.1 → 3.2.2\""), "{html}");
    assert!(!html.contains("slot 3.3:"), "{html}");
    let (_, d) = get(&h, "/fragments/package-detail?cp=dev-lang/ruby").await;
    assert!(d.contains("slot 3.2: 3.2.1 → 3.2.2"), "{d}");
    let (_, p) = get(&h, "/packages/dev-lang/ruby").await;
    assert!(p.contains("Aggiornabile"), "{p}");
    let (_, p) = get(&h, "/packages/app-misc/edge").await;
    assert!(!p.contains("Aggiornabile"), "{p}");
}

#[tokio::test]
async fn per_package_rules_change_the_badge() {
    let h = boot().await;
    // package.accept_keywords line: ~amd64 version accepted on a stable host.
    let (_, html) = get(&h, "/fragments/search-rows?q=kwtest").await;
    assert!(html.contains("title=\"slot 0: 1.0 → 1.1\""), "{html}");
    // package.unmask: the masked 1.1 becomes visible.
    let (_, html) = get(&h, "/fragments/search-rows?q=unmtest").await;
    assert!(html.contains("title=\"slot 0: 1.0 → 1.1\""), "{html}");
    // package.mask: the visible 1.1 is hidden.
    let (_, html) = get(&h, "/fragments/search-rows?q=msktest").await;
    assert!(!html.contains("Aggiornabile"), "{html}");
    // Same answer from the package page and the JSON API.
    let (_, p) = get(&h, "/packages/app-misc/kwtest").await;
    assert!(p.contains("Aggiornabile"), "{p}");
    let (_, j) = get(&h, "/api/v1/packages/search?q=kwtest").await;
    assert!(
        j.contains("\"upgradable\":true") && !j.contains("in_plan"),
        "{j}"
    );
}

#[tokio::test]
async fn package_env_accept_keywords_change_the_badge() {
    let h = boot().await;
    // package.env covers `app-misc/env*` with ACCEPT_KEYWORDS="~amd64".
    let (_, html) = get(&h, "/fragments/search-rows?q=envtest").await;
    assert!(html.contains("title=\"slot 0: 1.0 → 1.1\""), "{html}");
}

#[tokio::test]
async fn fresh_plan_confirms_or_questions_the_badge() {
    let h = boot().await;
    // Cold plan cache: no note, titles unchanged.
    let (_, html) = get(&h, "/fragments/search-rows?q=ruby").await;
    assert!(html.contains("title=\"slot 3.2: 3.2.1 → 3.2.2\""), "{html}");
    // Visiting /updates computes the default plan (only bash is upgraded).
    let (_, u) = get(&h, "/updates").await;
    assert!(u.contains("app-shells"), "{u}");
    let (_, html) = get(&h, "/fragments/search-rows?q=ruby").await;
    assert!(
        html.contains("(non nel piano corrente: bloccato o escluso)"),
        "{html}"
    );
    let (_, html) = get(&h, "/discover?q=bash").await;
    assert!(html.contains("(nel piano di aggiornamento)"), "{html}");
    let (_, j) = get(&h, "/api/v1/packages/search?q=ruby").await;
    assert!(j.contains("\"in_plan\":false"), "{j}");
}
