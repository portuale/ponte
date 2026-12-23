//! Pagine dei client remoti (`/clients`).
//!
//! Ogni controllo che cambia stato e' un `<form method="post">` semplice:
//! funziona senza JavaScript; `window.confirm` sull'eliminazione e' solo
//! un miglioramento. Gli errori di validazione rendono di nuovo il modulo
//! con 200, i valori gia' scritti e il messaggio sotto il campo.

use std::collections::HashMap;

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};

use crate::{
    AppState,
    batches::{Batch, BatchStatus},
    clients::{Client, FieldError, Placement, StrictHostKey},
    ledger::{LedgerRead, ledger_file, read_server_ledger},
};

/// Rotte delle pagine `/clients` e dei lotti multi-host (`/batches`).
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/clients", get(clients_page).post(clients_create))
        .route("/clients/new", get(client_new_page))
        .route("/clients/{name}", get(client_edit_page).post(client_update))
        .route("/clients/{name}/check", post(client_check))
        .route(
            "/clients/{name}/installed/refresh",
            post(client_installed_refresh),
        )
        .route(
            "/clients/{name}/ledger/refresh",
            post(client_ledger_refresh),
        )
        .route("/clients/{name}/delete", post(client_delete))
        .route("/batches", post(batches_create))
        .route("/batches/{id}", get(batch_page))
        .route("/batches/{id}/cancel", post(batch_cancel))
        .route("/fragments/batch/{id}", get(fragment_batch))
}

fn render_html(t: impl Template) -> String {
    t.render().unwrap_or_default()
}

struct ClientRow {
    name: String,
    host: String,
    user: String,
    agent: String,
    check_label: String,
    check_cls: &'static str,
    check_title: String,
    check_date: String,
    check_reason: String,
    note: String,
}

/// Secondi correnti (stesso orologio del resto delle pagine).
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Scadenza della verifica da `PONTE_CLIENT_CHECK_MAX_AGE`.
fn check_max_age() -> u64 {
    crate::client_check::max_age_secs(std::env::var("PONTE_CLIENT_CHECK_MAX_AGE").ok().as_deref())
}

/// Etichetta, classe del badge, titolo, data e motivo per la tabella
/// `/clients` dallo stato di [`crate::client_check::state`].
fn check_view(
    c: &Client,
    now: u64,
    max_age: u64,
) -> (String, &'static str, String, String, String) {
    match crate::client_check::state(c, now, max_age) {
        crate::client_check::CheckState::Never => (
            crate::i18n::t("mai verificato"),
            "badge d",
            String::new(),
            String::new(),
            String::new(),
        ),
        crate::client_check::CheckState::Ok => {
            let date = c
                .last_check
                .as_ref()
                .map_or_else(String::new, |l| crate::pages_ops::fmt_ts(l.at));
            (
                crate::i18n::t("verificato"),
                "badge b-ok",
                String::new(),
                date,
                String::new(),
            )
        }
        crate::client_check::CheckState::Stale => {
            let date = c
                .last_check
                .as_ref()
                .map_or_else(String::new, |l| crate::pages_ops::fmt_ts(l.at));
            (
                crate::i18n::t("verifica scaduta"),
                "badge b-upd",
                String::new(),
                date,
                String::new(),
            )
        }
        crate::client_check::CheckState::Failed => {
            let reason = c
                .last_check
                .as_ref()
                .and_then(|l| l.reason.clone())
                .unwrap_or_default();
            (
                crate::i18n::t("verifica fallita"),
                "badge k-ma",
                reason.clone(),
                String::new(),
                reason,
            )
        }
    }
}

#[derive(Template)]
#[template(path = "clients.html")]
struct ClientsTpl {
    title: String,
    active: &'static str,
    clients: Vec<ClientRow>,
    /// Refusal of the «Installa su selezionati» form (422, values kept).
    notice: String,
}

fn client_rows(state: &AppState) -> Vec<ClientRow> {
    let now = now_secs();
    let max_age = check_max_age();
    state
        .clients
        .list()
        .into_iter()
        .map(|c| {
            let (check_label, check_cls, check_title, check_date, check_reason) =
                check_view(&c, now, max_age);
            ClientRow {
                name: c.name.clone(),
                host: c.host.clone(),
                user: c.user.clone().unwrap_or_else(|| "—".to_owned()),
                agent: c.agent.clone(),
                check_label,
                check_cls,
                check_title,
                check_date,
                check_reason,
                note: c.note.clone().unwrap_or_default(),
            }
        })
        .collect()
}

async fn clients_page(State(state): State<AppState>) -> Html<String> {
    crate::client_check::record_finished(&state.jobs, &state.clients);
    Html(render_html(ClientsTpl {
        title: crate::i18n::t("Client"),
        active: "clients",
        clients: client_rows(&state),
        notice: String::new(),
    }))
}

/// Una riga del ledger già formattata per la tabella (`client_form.html`).
struct LedgerRow {
    date: String,
    repo: String,
    commit: String,
    cpv: String,
}

#[derive(Template)]
#[template(path = "client_form.html")]
struct ClientFormTpl {
    title: String,
    active: &'static str,
    is_new: bool,
    action: String,
    name: String,
    agent: String,
    host: String,
    user: String,
    port: String,
    key_file: String,
    strict_host_key: String,
    root: String,
    etc_side: String,
    etc_path: String,
    vdb_side: String,
    vdb_path: String,
    edb_side: String,
    edb_path: String,
    portuale_dir: String,
    ssh_args: String,
    portuale_binary: String,
    timeout: String,
    max_clock_skew: String,
    require_ledger_match: bool,
    note: String,
    ledger_path: String,
    ledger_notice: String,
    ledger_rows: Vec<LedgerRow>,
    /// Ledger letto dal client (P63).
    client_ledger: ClientLedger,
    /// Badge dello stato di verifica nella pagina di modifica.
    has_check: bool,
    check_label: String,
    check_cls: &'static str,
    check_title: String,
    check_date: String,
    check_reason: String,
    name_error: String,
    agent_error: String,
    host_error: String,
    user_error: String,
    port_error: String,
    key_file_error: String,
    strict_host_key_error: String,
    root_error: String,
    etc_portage_error: String,
    vdb_error: String,
    edb_error: String,
    portuale_dir_error: String,
    ssh_args_error: String,
    portuale_binary_error: String,
    timeout_error: String,
    max_clock_skew_error: String,
    note_error: String,
    form_error: String,
}

impl ClientFormTpl {
    /// Modulo vuoto per `/clients/new`.
    fn empty() -> Self {
        Self {
            title: crate::i18n::t("Nuovo client"),
            active: "clients",
            is_new: true,
            action: "/clients".to_owned(),
            name: String::new(),
            agent: String::new(),
            host: String::new(),
            user: String::new(),
            port: String::new(),
            key_file: String::new(),
            strict_host_key: String::new(),
            root: String::new(),
            etc_side: "server".to_owned(),
            etc_path: String::new(),
            vdb_side: "server".to_owned(),
            vdb_path: String::new(),
            edb_side: "server".to_owned(),
            edb_path: String::new(),
            portuale_dir: String::new(),
            ssh_args: String::new(),
            portuale_binary: String::new(),
            timeout: String::new(),
            max_clock_skew: String::new(),
            require_ledger_match: false,
            note: String::new(),
            ledger_path: String::new(),
            ledger_notice: String::new(),
            ledger_rows: Vec::new(),
            client_ledger: ClientLedger::default(),
            has_check: false,
            check_label: String::new(),
            check_cls: "badge d",
            check_title: String::new(),
            check_date: String::new(),
            check_reason: String::new(),
            name_error: String::new(),
            agent_error: String::new(),
            host_error: String::new(),
            user_error: String::new(),
            port_error: String::new(),
            key_file_error: String::new(),
            strict_host_key_error: String::new(),
            root_error: String::new(),
            etc_portage_error: String::new(),
            vdb_error: String::new(),
            edb_error: String::new(),
            portuale_dir_error: String::new(),
            ssh_args_error: String::new(),
            portuale_binary_error: String::new(),
            timeout_error: String::new(),
            max_clock_skew_error: String::new(),
            note_error: String::new(),
            form_error: String::new(),
        }
    }

    /// Modulo riempito da un client registrato (pagina di modifica).
    fn from_client(c: &Client, action: &str, title: String, is_new: bool) -> Self {
        let mut form = Self::empty();
        form.title = title;
        form.is_new = is_new;
        form.action = action.to_owned();
        form.name = c.name.clone();
        form.agent = c.agent.clone();
        form.host = c.host.clone();
        form.user = c.user.clone().unwrap_or_default();
        form.port = c.port.map(|p| p.to_string()).unwrap_or_default();
        form.key_file = c.key_file.clone().unwrap_or_default();
        form.strict_host_key = match &c.strict_host_key {
            None => String::new(),
            Some(StrictHostKey::AcceptNew) => "accept-new".to_owned(),
            Some(StrictHostKey::Yes) => "yes".to_owned(),
            Some(StrictHostKey::No) => "no".to_owned(),
        };
        form.root = c.root.clone().unwrap_or_default();
        let (side, path) = match &c.etc_portage {
            None => ("server".to_owned(), String::new()),
            Some(p) => (
                match p.side {
                    crate::clients::Side::Client => "client".to_owned(),
                    crate::clients::Side::Server => "server".to_owned(),
                },
                p.path.clone(),
            ),
        };
        form.etc_side = side;
        form.etc_path = path;
        let (side, path) = match &c.vdb {
            None => ("server".to_owned(), String::new()),
            Some(p) => (
                match p.side {
                    crate::clients::Side::Client => "client".to_owned(),
                    crate::clients::Side::Server => "server".to_owned(),
                },
                p.path.clone(),
            ),
        };
        form.vdb_side = side;
        form.vdb_path = path;
        let (side, path) = match &c.edb {
            None => ("server".to_owned(), String::new()),
            Some(p) => (
                match p.side {
                    crate::clients::Side::Client => "client".to_owned(),
                    crate::clients::Side::Server => "server".to_owned(),
                },
                p.path.clone(),
            ),
        };
        form.edb_side = side;
        form.edb_path = path;
        form.portuale_dir = c.portuale_dir.clone().unwrap_or_default();
        form.ssh_args = c.ssh_args.clone().unwrap_or_default();
        form.portuale_binary = c.portuale_binary.clone().unwrap_or_default();
        form.timeout = c.timeout.map(|v| v.to_string()).unwrap_or_default();
        form.max_clock_skew = c.max_clock_skew.map(|v| v.to_string()).unwrap_or_default();
        form.require_ledger_match = c.require_ledger_match;
        form.note = c.note.clone().unwrap_or_default();
        form.fill_check(c);
        form
    }

    /// Badge di stato per la pagina di modifica (`!is_new`).
    fn fill_check(&mut self, c: &Client) {
        let (label, cls, title, date, reason) = check_view(c, now_secs(), check_max_age());
        self.has_check = true;
        self.check_label = label;
        self.check_cls = cls;
        self.check_title = title;
        self.check_date = date;
        self.check_reason = reason;
    }

    /// Modulo riempito dai valori inviati (errori di validazione: si
    /// ritrovano come li hai scritti).
    fn from_map(map: &HashMap<String, String>, action: &str, title: String, is_new: bool) -> Self {
        let mut form = Self::empty();
        form.title = title;
        form.is_new = is_new;
        form.action = action.to_owned();
        form.name = map.get("name").cloned().unwrap_or_default();
        form.agent = map.get("agent").cloned().unwrap_or_default();
        form.host = map.get("host").cloned().unwrap_or_default();
        form.user = map.get("user").cloned().unwrap_or_default();
        form.port = map.get("port").cloned().unwrap_or_default();
        form.key_file = map.get("key_file").cloned().unwrap_or_default();
        form.strict_host_key = map.get("strict_host_key").cloned().unwrap_or_default();
        form.root = map.get("root").cloned().unwrap_or_default();
        form.etc_side = map
            .get("etc_portage_side")
            .cloned()
            .unwrap_or_else(|| "server".to_owned());
        form.etc_path = map.get("etc_portage_path").cloned().unwrap_or_default();
        form.vdb_side = map
            .get("vdb_side")
            .cloned()
            .unwrap_or_else(|| "server".to_owned());
        form.vdb_path = map.get("vdb_path").cloned().unwrap_or_default();
        form.edb_side = map
            .get("edb_side")
            .cloned()
            .unwrap_or_else(|| "server".to_owned());
        form.edb_path = map.get("edb_path").cloned().unwrap_or_default();
        form.portuale_dir = map.get("portuale_dir").cloned().unwrap_or_default();
        form.ssh_args = map.get("ssh_args").cloned().unwrap_or_default();
        form.portuale_binary = map.get("portuale_binary").cloned().unwrap_or_default();
        form.timeout = map.get("timeout").cloned().unwrap_or_default();
        form.max_clock_skew = map.get("max_clock_skew").cloned().unwrap_or_default();
        form.require_ledger_match = matches!(
            map.get("require_ledger_match").map(String::as_str),
            Some("on" | "true" | "1")
        );
        form.note = map.get("note").cloned().unwrap_or_default();
        form
    }

    /// Messaggi di validazione sotto i campi.
    fn apply_errors(&mut self, errs: &[FieldError]) {
        for e in errs {
            let msg = e.message.clone();
            match e.field {
                "name" if self.name_error.is_empty() => self.name_error = msg,
                "agent" if self.agent_error.is_empty() => self.agent_error = msg,
                "host" if self.host_error.is_empty() => self.host_error = msg,
                "user" if self.user_error.is_empty() => self.user_error = msg,
                "port" if self.port_error.is_empty() => self.port_error = msg,
                "key_file" if self.key_file_error.is_empty() => self.key_file_error = msg,
                "strict_host_key" if self.strict_host_key_error.is_empty() => {
                    self.strict_host_key_error = msg;
                }
                "root" if self.root_error.is_empty() => self.root_error = msg,
                "etc_portage" if self.etc_portage_error.is_empty() => {
                    self.etc_portage_error = msg;
                }
                "vdb" if self.vdb_error.is_empty() => self.vdb_error = msg,
                "edb" if self.edb_error.is_empty() => self.edb_error = msg,
                "portuale_dir" if self.portuale_dir_error.is_empty() => {
                    self.portuale_dir_error = msg;
                }
                "ssh_args" if self.ssh_args_error.is_empty() => self.ssh_args_error = msg,
                "portuale_binary" if self.portuale_binary_error.is_empty() => {
                    self.portuale_binary_error = msg;
                }
                "timeout" if self.timeout_error.is_empty() => self.timeout_error = msg,
                "max_clock_skew" if self.max_clock_skew_error.is_empty() => {
                    self.max_clock_skew_error = msg;
                }
                "note" if self.note_error.is_empty() => self.note_error = msg,
                _ => {
                    if self.form_error.is_empty() {
                        self.form_error = msg;
                    }
                }
            }
        }
    }

    /// Sezione di sola lettura del ledger lato server (P57): solo la
    /// pagina di modifica la mostra, il modulo nuovo resta senza.
    fn fill_ledger(&mut self, state: &AppState, host: &str) {
        let pkgdir = state.config.pkgdir.as_deref();
        match read_server_ledger(pkgdir, host) {
            LedgerRead::NotConfigured => {
                self.ledger_path = String::new();
                self.ledger_notice = crate::i18n::t(
                    "PKGDIR non configurato (PONTE_PKGDIR): il ledger non si legge.",
                );
                self.ledger_rows = Vec::new();
            }
            LedgerRead::Missing => {
                self.ledger_path = pkgdir
                    .map(|dir| ledger_file(dir, host).display().to_string())
                    .unwrap_or_default();
                self.ledger_notice = crate::i18n::t(
                    "Nessun ledger per questo client: non è ancora stato installato nulla.",
                );
                self.ledger_rows = Vec::new();
            }
            LedgerRead::Unreadable(e) => {
                self.ledger_path = pkgdir
                    .map(|dir| ledger_file(dir, host).display().to_string())
                    .unwrap_or_default();
                self.ledger_notice = crate::i18n::tf("Ledger non leggibile: {0}", &[&e]);
                self.ledger_rows = Vec::new();
            }
            LedgerRead::Lines(lines) => {
                self.ledger_path = pkgdir
                    .map(|dir| ledger_file(dir, host).display().to_string())
                    .unwrap_or_default();
                self.ledger_notice = String::new();
                self.ledger_rows = lines
                    .into_iter()
                    .rev()
                    .map(|l| LedgerRow {
                        date: crate::pages_ops::fmt_ts(l.ts),
                        repo: l.repo,
                        commit: l.commit,
                        cpv: l.cpv,
                    })
                    .collect();
            }
        }
    }
}

fn trimmed(map: &HashMap<String, String>, key: &str) -> String {
    map.get(key).cloned().unwrap_or_default().trim().to_owned()
}

fn opt_trimmed(map: &HashMap<String, String>, key: &str) -> Option<String> {
    let v = trimmed(map, key);
    if v.is_empty() { None } else { Some(v) }
}

fn parse_side(map: &HashMap<String, String>, key: &str) -> crate::clients::Side {
    if map.get(key).is_some_and(|v| v == "client") {
        crate::clients::Side::Client
    } else {
        crate::clients::Side::Server
    }
}

fn parse_placement(
    map: &HashMap<String, String>,
    side_key: &str,
    path_key: &str,
) -> Option<Placement> {
    let path = trimmed(map, path_key);
    if path.is_empty() {
        None
    } else {
        Some(Placement {
            side: parse_side(map, side_key),
            path,
        })
    }
}

/// `Client` dai valori del modulo, con gli errori di conversione dei
/// numeri e della politica host-key (il resto lo controlla `validate`).
fn client_from_map(map: &HashMap<String, String>) -> (Client, Vec<FieldError>) {
    let mut parse_errs: Vec<FieldError> = Vec::new();
    let port = match trimmed(map, "port").as_str() {
        "" => None,
        s => match s.parse::<u16>() {
            Ok(v) => Some(v),
            Err(_) => {
                parse_errs.push(FieldError {
                    field: "port",
                    message: crate::i18n::t("porta non valida: usa un valore tra 1 e 65535"),
                });
                None
            }
        },
    };
    let timeout = match trimmed(map, "timeout").as_str() {
        "" => None,
        s => match s.parse::<u32>() {
            Ok(v) => Some(v),
            Err(_) => {
                parse_errs.push(FieldError {
                    field: "timeout",
                    message: crate::i18n::t("timeout non valido: usa un valore tra 1 e 600"),
                });
                None
            }
        },
    };
    let max_clock_skew = match trimmed(map, "max_clock_skew").as_str() {
        "" => None,
        s => match s.parse::<u32>() {
            Ok(v) => Some(v),
            Err(_) => {
                parse_errs.push(FieldError {
                    field: "max_clock_skew",
                    message: crate::i18n::t(
                        "scarto massimo orologio non valido: usa un valore tra 0 e 86400",
                    ),
                });
                None
            }
        },
    };
    let strict_host_key = match trimmed(map, "strict_host_key").as_str() {
        "" => None,
        "accept-new" => Some(StrictHostKey::AcceptNew),
        "yes" => Some(StrictHostKey::Yes),
        "no" => Some(StrictHostKey::No),
        _ => {
            parse_errs.push(FieldError {
                field: "strict_host_key",
                message: crate::i18n::t("politica host-key non valida: usa accept-new, yes o no"),
            });
            None
        }
    };
    let agent = trimmed(map, "agent");
    let agent = if agent.is_empty() {
        "default".to_owned()
    } else {
        agent
    };
    let client = Client {
        name: trimmed(map, "name"),
        agent,
        host: trimmed(map, "host"),
        user: opt_trimmed(map, "user"),
        port,
        key_file: opt_trimmed(map, "key_file"),
        strict_host_key,
        root: opt_trimmed(map, "root"),
        etc_portage: parse_placement(map, "etc_portage_side", "etc_portage_path"),
        vdb: parse_placement(map, "vdb_side", "vdb_path"),
        edb: parse_placement(map, "edb_side", "edb_path"),
        portuale_dir: opt_trimmed(map, "portuale_dir"),
        ssh_args: opt_trimmed(map, "ssh_args"),
        portuale_binary: opt_trimmed(map, "portuale_binary"),
        timeout,
        max_clock_skew,
        require_ledger_match: matches!(
            map.get("require_ledger_match").map(String::as_str),
            Some("on" | "true" | "1")
        ),
        note: opt_trimmed(map, "note"),
        last_check: None,
    };
    (client, parse_errs)
}

/// Tutti gli errori: conversione + `validate`.
fn validate_client(client: &Client, mut errs: Vec<FieldError>) -> Result<(), Vec<FieldError>> {
    if let Err(mut v) = crate::clients::validate(client) {
        errs.append(&mut v);
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

async fn client_new_page() -> Html<String> {
    Html(render_html(ClientFormTpl::empty()))
}

/// `POST /clients`: crea e va all'elenco; input invalido rende di nuovo
/// il modulo con 200, valori conservati e messaggi sotto i campi.
async fn clients_create(
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (client, parse_errs) = client_from_map(&form);
    match validate_client(&client, parse_errs) {
        Err(errs) => {
            let mut view =
                ClientFormTpl::from_map(&form, "/clients", crate::i18n::t("Nuovo client"), true);
            view.apply_errors(&errs);
            (StatusCode::OK, Html(render_html(view))).into_response()
        }
        Ok(()) => match state.clients.create(client) {
            Ok(()) => Redirect::to("/clients").into_response(),
            Err(crate::clients::StoreError::Invalid(errs)) => {
                let mut view = ClientFormTpl::from_map(
                    &form,
                    "/clients",
                    crate::i18n::t("Nuovo client"),
                    true,
                );
                view.apply_errors(&errs);
                (StatusCode::OK, Html(render_html(view))).into_response()
            }
            Err(crate::clients::StoreError::Duplicate) => {
                let mut view = ClientFormTpl::from_map(
                    &form,
                    "/clients",
                    crate::i18n::t("Nuovo client"),
                    true,
                );
                view.apply_errors(&[FieldError {
                    field: "name",
                    message: crate::i18n::t("nome già registrato: scegline un altro"),
                }]);
                (StatusCode::OK, Html(render_html(view))).into_response()
            }
            Err(crate::clients::StoreError::NotFound) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(format!(
                    "<p>{}</p>",
                    crate::ansi::escape_html(&crate::i18n::t("errore interno: riprova")),
                )),
            )
                .into_response(),
            Err(crate::clients::StoreError::Io(msg)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(format!("<p>{}</p>", crate::ansi::escape_html(&msg))),
            )
                .into_response(),
        },
    }
}

/// `GET /clients/{name}`: modulo di modifica riempito; sconosciuto = 404.
async fn client_edit_page(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    crate::client_check::record_finished(&state.jobs, &state.clients);
    let Some(client) = state.clients.get(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    };
    let action = format!("/clients/{name}");
    let mut view =
        ClientFormTpl::from_client(&client, &action, crate::i18n::t("Modifica client"), false);
    view.fill_ledger(&state, &client.host);
    view.client_ledger = client_ledger(&state, &client);
    Html(render_html(view)).into_response()
}

/// `POST /clients/{name}`: aggiorna e va all'elenco; input invalido rende
/// di nuovo il modulo con 200.
async fn client_update(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let Some(existing) = state.clients.get(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    };
    let (mut client, parse_errs) = client_from_map(&form);
    client.last_check = existing.last_check.clone();
    match validate_client(&client, parse_errs) {
        Err(errs) => {
            let mut view = ClientFormTpl::from_map(
                &form,
                &format!("/clients/{name}"),
                crate::i18n::t("Modifica client"),
                false,
            );
            view.apply_errors(&errs);
            view.fill_check(&existing);
            view.fill_ledger(&state, &existing.host);
            (StatusCode::OK, Html(render_html(view))).into_response()
        }
        Ok(()) => match state.clients.update(&name, client) {
            Ok(()) => Redirect::to("/clients").into_response(),
            Err(crate::clients::StoreError::Invalid(errs)) => {
                let mut view = ClientFormTpl::from_map(
                    &form,
                    &format!("/clients/{name}"),
                    crate::i18n::t("Modifica client"),
                    false,
                );
                view.apply_errors(&errs);
                view.fill_check(&existing);
                view.fill_ledger(&state, &existing.host);
                (StatusCode::OK, Html(render_html(view))).into_response()
            }
            Err(crate::clients::StoreError::Duplicate) => {
                let mut view = ClientFormTpl::from_map(
                    &form,
                    &format!("/clients/{name}"),
                    crate::i18n::t("Modifica client"),
                    false,
                );
                view.apply_errors(&[FieldError {
                    field: "name",
                    message: crate::i18n::t("nome già registrato: scegline un altro"),
                }]);
                view.fill_check(&existing);
                view.fill_ledger(&state, &existing.host);
                (StatusCode::OK, Html(render_html(view))).into_response()
            }
            Err(crate::clients::StoreError::NotFound) => (
                StatusCode::NOT_FOUND,
                Html(format!(
                    "<p>{}</p>",
                    crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
                )),
            )
                .into_response(),
            Err(crate::clients::StoreError::Io(msg)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(format!("<p>{}</p>", crate::ansi::escape_html(&msg))),
            )
                .into_response(),
        },
    }
}

/// `POST /clients/{name}/check`: avvia la verifica del client e torna
/// all'elenco. Client ignoto = 404; se c'e' gia' un job `client-check`
/// accodato o in corso per quel client non ne crea un altro.
async fn client_check(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let Some(client) = state.clients.get(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    };
    let running = state.jobs.list().iter().any(|j| {
        j.kind == "client-check"
            && matches!(
                j.status,
                crate::jobs::Status::Queued | crate::jobs::Status::Running
            )
            && j.target_host.as_deref() == Some(name.as_str())
    });
    if !running {
        let argv = crate::remote::check_argv(&crate::api::remote_program(&state), &client);
        if client.agent == "default" {
            state
                .jobs
                .create_remote("client-check", argv, Some(name.clone()), None);
        } else {
            state.jobs.create_remote_with_agent(
                "client-check",
                argv,
                Some(name.clone()),
                None,
                Some(client.agent.clone()),
            );
        }
    }
    Redirect::to("/clients").into_response()
}

/// `POST /clients/{name}/installed/refresh`: avvia la rilettura degli
/// installati e torna alla pagina del client. Client ignoto = 404; se c'è
/// già un job `client-installed` accodato o in corso non ne crea un altro.
async fn client_installed_refresh(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    let Some(client) = state.clients.get(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    };
    let running = state.jobs.list().iter().any(|j| {
        j.kind == "client-installed"
            && matches!(
                j.status,
                crate::jobs::Status::Queued | crate::jobs::Status::Running
            )
            && j.target_host.as_deref() == Some(name.as_str())
    });
    if !running {
        let argv = crate::remote::list_installed_argv(&crate::api::remote_program(&state), &client);
        if client.agent == "default" {
            state
                .jobs
                .create_remote("client-installed", argv, Some(name.clone()), None);
        } else {
            state.jobs.create_remote_with_agent(
                "client-installed",
                argv,
                Some(name.clone()),
                None,
                Some(client.agent.clone()),
            );
        }
    }
    Redirect::to(&format!("/installed?client={name}")).into_response()
}

/// La sezione «Ledger sul client»: cache, attesa ed eventuale errore.
#[derive(Default)]
struct ClientLedger {
    age: String,
    running: bool,
    error: String,
    /// C'è una lettura in cache (anche vuota).
    known: bool,
    rows: Vec<LedgerRow>,
}

fn ledger_job_active(state: &AppState, name: &str) -> bool {
    state.jobs.list().iter().any(|j| {
        j.kind == "client-ledger"
            && !j.status.is_terminal()
            && j.target_host.as_deref() == Some(name)
    })
}

fn start_ledger_read(state: &AppState, client: &Client) {
    if ledger_job_active(state, &client.name) {
        return;
    }
    let argv = crate::remote::list_ledger_argv(&crate::api::remote_program(state), client);
    let agent = (client.agent != "default").then(|| client.agent.clone());
    state.jobs.create_remote_with_agent(
        "client-ledger",
        argv,
        Some(client.name.clone()),
        None,
        agent,
    );
}

/// Stessa regola degli installati: si rilegge quando la cache manca o è
/// scaduta; dopo un fallimento solo a richiesta.
fn client_ledger(state: &AppState, client: &Client) -> ClientLedger {
    let dir = state.config.client_ledger_dir();
    let name = client.name.as_str();
    crate::client_ledger::absorb_finished(&state.jobs, &dir, name);
    let snapshot = crate::client_ledger::read_snapshot(&dir, name);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let ttl = crate::client_installed::ttl_secs(
        std::env::var("PONTE_CLIENT_INSTALLED_TTL").ok().as_deref(),
    );
    let failed = state
        .jobs
        .list()
        .into_iter()
        .filter(|j| {
            j.kind == "client-ledger"
                && j.status == crate::jobs::Status::Failed
                && j.target_host.as_deref() == Some(name)
                && snapshot.as_ref().is_none_or(|s| s.at <= j.created_at)
        })
        .max_by(|a, b| a.id.cmp(&b.id));
    let stale = snapshot
        .as_ref()
        .is_none_or(|s| crate::client_installed::is_stale(s.at, now, ttl));
    if stale && failed.is_none() {
        start_ledger_read(state, client);
    }
    let error = failed
        .map(|job| {
            let log = state
                .jobs
                .log_path(&job.id)
                .and_then(|p| std::fs::read(p).ok())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            crate::remote_diag::diagnose_run(job.remote.as_ref(), &log, job.exit_code).map_or_else(
                || crate::i18n::t("Lettura del ledger dal client fallita."),
                |d| format!("{} {}", d.message, d.remedy),
            )
        })
        .unwrap_or_default();
    ClientLedger {
        age: snapshot.as_ref().map_or_else(String::new, |s| {
            crate::i18n::tf(
                "dati di {0}",
                &[&crate::cache::format_age(now.saturating_sub(s.at))],
            )
        }),
        running: ledger_job_active(state, name),
        error,
        known: snapshot.is_some(),
        rows: snapshot
            .map(|s| {
                s.lines
                    .into_iter()
                    .rev()
                    .map(|l| LedgerRow {
                        date: crate::pages_ops::fmt_ts(l.ts),
                        repo: l.repo,
                        commit: l.commit,
                        cpv: l.cpv,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// `POST /clients/{name}/ledger/refresh`: rilegge il ledger dal client.
async fn client_ledger_refresh(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let Some(client) = state.clients.get(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response();
    };
    start_ledger_read(&state, &client);
    Redirect::to(&format!("/clients/{name}")).into_response()
}

/// `POST /clients/{name}/delete`: elimina e va all'elenco.
async fn client_delete(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    match state.clients.delete(&name) {
        Ok(()) => Redirect::to("/clients").into_response(),
        Err(crate::clients::StoreError::NotFound) => (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Client non trovato."))
            )),
        )
            .into_response(),
        Err(crate::clients::StoreError::Io(msg)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(format!("<p>{}</p>", crate::ansi::escape_html(&msg))),
        )
            .into_response(),
        Err(crate::clients::StoreError::Invalid(_)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("errore interno: riprova")),
            )),
        )
            .into_response(),
        Err(crate::clients::StoreError::Duplicate) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("errore interno: riprova")),
            )),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------
// Lotti multi-host (`/batches`)
// ---------------------------------------------------------------------

/// Stato italiano di un job del lotto (le stesse parole della coda).
fn batch_job_status(status: crate::jobs::Status) -> (String, &'static str) {
    match status {
        crate::jobs::Status::Queued => (crate::i18n::t("in attesa"), "ops-st ops-st-q"),
        crate::jobs::Status::Running => (crate::i18n::t("in esecuzione"), "ops-st ops-st-run"),
        crate::jobs::Status::Done => (crate::i18n::t("completato"), "ops-st ops-st-ok"),
        crate::jobs::Status::Failed => (crate::i18n::t("fallito"), "ops-st ops-st-ko"),
        crate::jobs::Status::Cancelled => (crate::i18n::t("annullato"), "ops-st ops-st-q"),
    }
}

/// Stato italiano del lotto intero (in più «interrotto» dopo un riavvio).
fn batch_overall_status(status: BatchStatus) -> (String, &'static str) {
    match status {
        BatchStatus::Queued => (crate::i18n::t("in attesa"), "ops-st ops-st-q"),
        BatchStatus::Running => (crate::i18n::t("in esecuzione"), "ops-st ops-st-run"),
        BatchStatus::Done => (crate::i18n::t("completato"), "ops-st ops-st-ok"),
        BatchStatus::Failed => (crate::i18n::t("fallito"), "ops-st ops-st-ko"),
        BatchStatus::Cancelled => (crate::i18n::t("annullato"), "ops-st ops-st-q"),
        BatchStatus::Interrupted => (crate::i18n::t("interrotto"), "ops-st ops-st-warn"),
    }
}

/// Righe host → stato → link al job → causa, per la pagina e il frammento.
/// Un job sconosciuto (riavvio: i job sono solo in memoria) si legge
/// «interrotto», come lo stato del lotto. La causa c'e' solo per un job
/// fallito con `target_host` il cui log mostra un errore noto.
fn render_batch_table(state: &AppState, batch: &Batch) -> String {
    let mut rows = String::new();
    let names = state.agent_names();
    let multi = names.len() > 1;
    let show_default = multi && names.iter().any(|n| n == "default");
    for item in &batch.items {
        let job = state.jobs.get(&item.job_id);
        let (label, cls) = match job.as_ref().map(|job| job.status) {
            Some(status) => batch_job_status(status),
            None => (crate::i18n::t("interrotto"), "ops-st ops-st-warn"),
        };
        let cause = job
            .as_ref()
            .and_then(|job| crate::pages_ops::job_diagnosis(state, job))
            .map(|diag| format!("{} — {}", diag.message, diag.remedy))
            .unwrap_or_default();
        let short: String = item.job_id.chars().take(8).collect();
        // The agent of the row is the one the job actually runs on
        // (S43): batch jobs carry the agent of their client, `default`
        // clients carry none. With several agents configured the `default`
        // lane shows `default` (display only: `Job.agent` stays `None`,
        // the scheduler lane does not change; `tool` jobs never show it).
        // Unknown clients show no name.
        let agent = if multi {
            job.as_ref()
                .map(|job| {
                    job.agent.clone().unwrap_or_else(|| {
                        if show_default && job.kind != "tool" {
                            "default".to_owned()
                        } else {
                            String::new()
                        }
                    })
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let host_cell = if agent.is_empty() {
            crate::ansi::escape_html(&item.client)
        } else {
            format!(
                "{} <span class=\"ops-agent\">{}</span>",
                crate::ansi::escape_html(&item.client),
                crate::ansi::escape_html(&agent),
            )
        };
        rows.push_str(&format!(
            "<tr><td>{host_cell}</td><td><span class=\"{cls}\">{label}</span></td><td><a class=\"mono\" href=\"/queue?job={}\">{short}</a></td><td>{}</td></tr>",
            crate::ansi::escape_html(&item.job_id),
            crate::ansi::escape_html(&cause),
        ));
    }
    format!(
        "<div class=\"card\"><table class=\"pkg\"><thead><tr><th>{host}</th><th>{status}</th><th>{job}</th><th>{cause}</th></tr></thead><tbody>{rows}</tbody></table></div>",
        host = crate::i18n::t("Host"),
        status = crate::i18n::t("Stato"),
        job = crate::i18n::t("Job"),
        cause = crate::i18n::t("Causa"),
    )
}

#[derive(Template)]
#[template(path = "batch.html")]
struct BatchTpl {
    title: String,
    active: &'static str,
    id: String,
    kind: String,
    status_label: String,
    status_cls: &'static str,
    stop_on_error: bool,
    table_html: String,
}

/// Avviso italiano per un modulo del lotto rifiutato (l'API risponde
/// inglese: il JSON non si traduce).
fn batch_error_notice(err: crate::api::BatchError) -> String {
    match err {
        crate::api::BatchError::MissingClients => crate::i18n::t("seleziona almeno un client"),
        crate::api::BatchError::UnknownClient(name) => {
            crate::i18n::tf("client sconosciuto: {0}", &[&name])
        }
        crate::api::BatchError::MissingAtoms => crate::i18n::t("indica gli atomi da installare"),
        crate::api::BatchError::InvalidAtom(message) => message,
    }
}

/// `POST /batches`: il modulo «Installa su selezionati» di `/clients`.
/// Nomi ignoti o atomi sbagliati rendono l'elenco con 422 e un avviso;
/// il successo va alla pagina del nuovo lotto.
async fn batches_create(
    State(state): State<AppState>,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let mut names = Vec::new();
    let mut atoms_raw = Vec::new();
    let mut keep_going = false;
    let mut stop_on_error = false;
    for (key, value) in form {
        match key.as_str() {
            "clients" => names.push(value),
            "atoms" => atoms_raw.push(value),
            "keep_going" => keep_going = matches!(value.as_str(), "on" | "true" | "1"),
            "stop_on_error" => stop_on_error = matches!(value.as_str(), "on" | "true" | "1"),
            _ => {}
        }
    }
    let atoms: Vec<String> = atoms_raw
        .join(" ")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let input =
        match crate::api::resolve_batch_input(&state, names, atoms, keep_going, stop_on_error) {
            Ok(input) => input,
            Err(e) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Html(render_html(ClientsTpl {
                        title: crate::i18n::t("Client"),
                        active: "clients",
                        clients: client_rows(&state),
                        notice: batch_error_notice(e),
                    })),
                )
                    .into_response();
            }
        };
    let program = crate::api::remote_program(&state);
    match state.batches.start(
        "install",
        &program,
        &input.clients,
        &input.atoms,
        input.keep_going,
        input.stop_on_error,
    ) {
        Ok(batch) => Redirect::to(&format!("/batches/{}", batch.id)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(format!("<p>{}</p>", crate::ansi::escape_html(&e))),
        )
            .into_response(),
    }
}

/// `GET /batches/{id}`: host → stato → link al job, con il frammento che
/// si aggiorna da solo come `queue-list`.
async fn batch_page(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(batch) = state.batches.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Lotto non trovato."))
            )),
        )
            .into_response();
    };
    let (status_label, status_cls) = batch_overall_status(state.batches.status_of(&batch));
    Html(render_html(BatchTpl {
        title: crate::i18n::t("Lotto"),
        active: "clients",
        id: batch.id.clone(),
        kind: batch.kind.clone(),
        status_label,
        status_cls,
        stop_on_error: batch.stop_on_error,
        table_html: render_batch_table(&state, &batch),
    }))
    .into_response()
}

/// `POST /batches/{id}/cancel`: annulla e torna alla pagina del lotto.
async fn batch_cancel(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if state.batches.get(&id).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p>{}</p>",
                crate::ansi::escape_html(&crate::i18n::t("Lotto non trovato."))
            )),
        )
            .into_response();
    }
    state.batches.cancel_batch(&id);
    Redirect::to(&format!("/batches/{id}")).into_response()
}

/// `GET /fragments/batch/{id}`: la sola tabella, per l'aggiornamento
/// della pagina ogni 3 s (stesso meccanismo di `queue-list`).
async fn fragment_batch(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.batches.get(&id) {
        Some(batch) => Html(render_batch_table(&state, &batch)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Html(format!(
                "<p class=\"error\">{}</p>",
                crate::i18n::t("Lotto non trovato.")
            )),
        )
            .into_response(),
    }
}
