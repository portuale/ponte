//! Registro dei client remoti: modello, validazione e archivio su file (P52).
//!
//! Solo percorsi in `key_file` e simili: nessuna lettura di chiavi.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Agent usato quando il campo manca nel JSON.
fn default_agent() -> String {
    "default".to_owned()
}

/// Politica di controllo della chiave host (`--remote-strict-host-key-checking`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StrictHostKey {
    AcceptNew,
    Yes,
    No,
}

/// Lato di un posizionamento (`server:/x` o `client:/x`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Client,
    Server,
}

/// Posizionamento di una directory tra client e server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub side: Side,
    pub path: String,
}

impl Placement {
    /// Divide `server:/x` in lato e percorso; accetta solo i prefissi
    /// `client:` e `server:`.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.split_once(':') {
            Some((side, path)) => {
                let side = match side {
                    "client" => Side::Client,
                    "server" => Side::Server,
                    _ => {
                        return Err(crate::i18n::t("lato non valido: usa client: o server:"));
                    }
                };
                Ok(Self {
                    side,
                    path: path.to_owned(),
                })
            }
            None => Err(crate::i18n::t("lato non valido: usa client: o server:")),
        }
    }
}

impl Display for Placement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let side = match self.side {
            Side::Client => "client",
            Side::Server => "server",
        };
        write!(f, "{side}:{}", self.path)
    }
}

/// Esito dell'ultima verifica (la riempie P53).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastCheck {
    pub at: u64,
    pub ok: bool,
    pub reason: Option<String>,
}

/// Un client remoto registrato.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Client {
    pub name: String,
    #[serde(default = "default_agent")]
    pub agent: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub key_file: Option<String>,
    pub strict_host_key: Option<StrictHostKey>,
    pub root: Option<String>,
    pub etc_portage: Option<Placement>,
    pub vdb: Option<Placement>,
    pub edb: Option<Placement>,
    pub portuale_dir: Option<String>,
    pub ssh_args: Option<String>,
    pub portuale_binary: Option<String>,
    pub timeout: Option<u32>,
    pub max_clock_skew: Option<u32>,
    #[serde(default)]
    pub require_ledger_match: bool,
    pub note: Option<String>,
    pub last_check: Option<LastCheck>,
}

/// Un campo rifiutato, con il messaggio già tradotto per la pagina.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

fn is_valid_name(s: &str) -> bool {
    let len = s.chars().count();
    if len == 0 || len > 32 {
        return false;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn is_valid_user(s: &str) -> bool {
    let len = s.chars().count();
    if len == 0 || len > 32 {
        return false;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn is_valid_host(s: &str) -> bool {
    let len = s.chars().count();
    if len == 0 || len > 253 {
        return false;
    }
    if s.starts_with('-') || s.starts_with('.') {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == ':' || c == '-')
        && !s.chars().any(|c| c == ' ' || c == '/')
}

// Nota: `host` non ammette `_`; la regola sopra lo ammetterebbe per
// sbaglio, quindi il controllo vero esclude `_` qui.
fn is_valid_host_strict(s: &str) -> bool {
    if !is_valid_host(s) {
        return false;
    }
    !s.contains('_')
}

/// Messaggio per un percorso rifiutato, o `None` se valido.
fn path_problem(path: &str, reject_double_slash_end: bool) -> Option<String> {
    if !path.starts_with('/') {
        return Some(crate::i18n::t(
            "percorso non valido: usa un percorso assoluto senza newline",
        ));
    }
    if path.starts_with('-') {
        return Some(crate::i18n::t(
            "percorso non valido: usa un percorso assoluto senza newline",
        ));
    }
    if path.contains(['\0', '\n']) {
        return Some(crate::i18n::t(
            "percorso non valido: usa un percorso assoluto senza newline",
        ));
    }
    if reject_double_slash_end && path.ends_with("//") {
        return Some(crate::i18n::t("percorso non valido: non finire con //"));
    }
    None
}

/// Valida un client; raccoglie tutti gli errori invece di fermarsi al primo.
pub fn validate(input: &Client) -> Result<(), Vec<FieldError>> {
    let mut errors: Vec<FieldError> = Vec::new();
    if !is_valid_name(&input.name) {
        errors.push(FieldError {
            field: "name",
            message: crate::i18n::t(
                "nome non valido: usa solo minuscole, cifre, - e _ (max 32 caratteri)",
            ),
        });
    }
    if !is_valid_name(&input.agent) {
        errors.push(FieldError {
            field: "agent",
            message: crate::i18n::t(
                "agent non valido: usa solo minuscole, cifre, - e _ (max 32 caratteri)",
            ),
        });
    }
    if !is_valid_host_strict(&input.host) {
        errors.push(FieldError {
            field: "host",
            message: crate::i18n::t(
                "host non valido: 1-253 caratteri tra lettere, cifre, punti, trattini e due punti, senza spazi, non cominciare per - o .",
            ),
        });
    }
    if let Some(user) = &input.user
        && !is_valid_user(user)
    {
        errors.push(FieldError {
            field: "user",
            message: crate::i18n::t(
                "utente non valido: usa solo minuscole, cifre, - e _ (max 32 caratteri)",
            ),
        });
    }
    if let Some(port) = input.port
        && port == 0
    {
        errors.push(FieldError {
            field: "port",
            message: crate::i18n::t("porta non valida: usa un valore tra 1 e 65535"),
        });
    }
    if let Some(path) = &input.key_file
        && let Some(message) = path_problem(path, false)
    {
        errors.push(FieldError {
            field: "key_file",
            message,
        });
    }
    if let Some(path) = &input.root
        && let Some(message) = path_problem(path, true)
    {
        errors.push(FieldError {
            field: "root",
            message,
        });
    }
    if let Some(path) = &input.portuale_dir
        && let Some(message) = path_problem(path, true)
    {
        errors.push(FieldError {
            field: "portuale_dir",
            message,
        });
    }
    if let Some(path) = &input.portuale_binary
        && let Some(message) = path_problem(path, false)
    {
        errors.push(FieldError {
            field: "portuale_binary",
            message,
        });
    }
    for (field, placement) in [
        ("etc_portage", &input.etc_portage),
        ("vdb", &input.vdb),
        ("edb", &input.edb),
    ] {
        if let Some(placement) = placement
            && let Some(message) = path_problem(&placement.path, false)
        {
            errors.push(FieldError { field, message });
        }
    }
    if let Some(args) = &input.ssh_args {
        if args.contains(['\0', '\n']) {
            errors.push(FieldError {
                field: "ssh_args",
                message: crate::i18n::t("argomenti ssh non validi: senza newline"),
            });
        } else if args.chars().count() > 512 {
            errors.push(FieldError {
                field: "ssh_args",
                message: crate::i18n::t("argomenti ssh troppo lunghi: max 512 caratteri"),
            });
        }
    }
    if let Some(timeout) = input.timeout
        && !(1..=600).contains(&timeout)
    {
        errors.push(FieldError {
            field: "timeout",
            message: crate::i18n::t("timeout non valido: usa un valore tra 1 e 600"),
        });
    }
    if let Some(skew) = input.max_clock_skew
        && skew > 86400
    {
        errors.push(FieldError {
            field: "max_clock_skew",
            message: crate::i18n::t(
                "scarto massimo orologio non valido: usa un valore tra 0 e 86400",
            ),
        });
    }
    if let Some(note) = &input.note
        && note.chars().count() > 500
    {
        errors.push(FieldError {
            field: "note",
            message: crate::i18n::t("nota troppo lunga: max 500 caratteri"),
        });
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Versione dell'archivio su file (`{"version":1,"clients":[...]}`).
const STORE_VERSION: u32 = 1;

/// Forma su disco del registro.
#[derive(Debug, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    clients: Vec<Client>,
}

/// Errore dell'archivio su file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// Il client non passa `validate`.
    Invalid(Vec<FieldError>),
    /// Nome già registrato.
    Duplicate,
    /// Nome sconosciuto.
    NotFound,
    /// I/O o schema incomprensibile (mai sovrascritto).
    Io(String),
}

impl Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(_) => write!(f, "invalid client"),
            Self::Duplicate => write!(f, "duplicate client"),
            Self::NotFound => write!(f, "client not found"),
            Self::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Messaggio per uno schema che non si capisce (mai sovrascritto).
fn unsupported_schema_message() -> String {
    "versione dello schema non supportata".to_owned()
}

/// Stato interno del registro (sempre dietro `Mutex`).
#[derive(Debug)]
struct Inner {
    path: PathBuf,
    clients: Vec<Client>,
    poisoned: Option<String>,
}

/// Registro su file, condiviso tra `AppState` e pagine/API.
///
/// `open` con file assente dà un registro vuoto, senza errore.
#[derive(Debug, Clone)]
pub struct ClientStore {
    inner: Arc<Mutex<Inner>>,
}

impl ClientStore {
    /// Apre il registro in `path`; file assente = vuoto.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self {
                inner: Arc::new(Mutex::new(Inner {
                    path,
                    clients: Vec::new(),
                    poisoned: None,
                })),
            },
            Err(e) => Self {
                inner: Arc::new(Mutex::new(Inner {
                    path,
                    clients: Vec::new(),
                    poisoned: Some(e.to_string()),
                })),
            },
            Ok(content) => match serde_json::from_str::<StoreFile>(&content) {
                Ok(data) if data.version == STORE_VERSION => Self {
                    inner: Arc::new(Mutex::new(Inner {
                        path,
                        clients: data.clients,
                        poisoned: None,
                    })),
                },
                Ok(_) => Self {
                    inner: Arc::new(Mutex::new(Inner {
                        path,
                        clients: Vec::new(),
                        poisoned: Some(unsupported_schema_message()),
                    })),
                },
                Err(parse_err) => {
                    // Se il JSON dice una versione diversa, è schema ignoto.
                    let poison = serde_json::from_str::<serde_json::Value>(&content)
                        .ok()
                        .and_then(|v| v.get("version").and_then(|x| x.as_u64()))
                        .map_or_else(
                            || {
                                // Senza `version` leggibile: schema ignoto.
                                if content.contains("\"version\"") {
                                    parse_err.to_string()
                                } else {
                                    unsupported_schema_message()
                                }
                            },
                            |ver| {
                                if u64::from(STORE_VERSION) == ver {
                                    parse_err.to_string()
                                } else {
                                    unsupported_schema_message()
                                }
                            },
                        );
                    Self {
                        inner: Arc::new(Mutex::new(Inner {
                            path,
                            clients: Vec::new(),
                            poisoned: Some(poison),
                        })),
                    }
                }
            },
        }
    }

    /// Tutti i client, ordinati per nome.
    pub fn list(&self) -> Vec<Client> {
        let guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut out = guard.clients.clone();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Un client per nome, se esiste.
    pub fn get(&self, name: &str) -> Option<Client> {
        let guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clients.iter().find(|c| c.name == name).cloned()
    }

    /// Valida e aggiunge un client, con scrittura atomica.
    pub fn create(&self, client: Client) -> Result<(), StoreError> {
        validate(&client).map_err(StoreError::Invalid)?;
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(msg) = guard.poisoned.clone() {
            return Err(StoreError::Io(msg));
        }
        if let Err(msg) = check_disk_version(&guard.path) {
            guard.poisoned = Some(msg.clone());
            return Err(StoreError::Io(msg));
        }
        if guard.clients.iter().any(|c| c.name == client.name) {
            return Err(StoreError::Duplicate);
        }
        let mut candidate = guard.clients.clone();
        candidate.push(client);
        save_locked(&guard.path, &candidate)?;
        guard.clients = candidate;
        Ok(())
    }

    /// Valida e sostituisce il client `name` (anche con un nome nuovo).
    pub fn update(&self, name: &str, updated: Client) -> Result<(), StoreError> {
        validate(&updated).map_err(StoreError::Invalid)?;
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(msg) = guard.poisoned.clone() {
            return Err(StoreError::Io(msg));
        }
        if let Err(msg) = check_disk_version(&guard.path) {
            guard.poisoned = Some(msg.clone());
            return Err(StoreError::Io(msg));
        }
        let pos = guard.clients.iter().position(|c| c.name == name);
        let Some(pos) = pos else {
            return Err(StoreError::NotFound);
        };
        if updated.name != name && guard.clients.iter().any(|c| c.name == updated.name) {
            return Err(StoreError::Duplicate);
        }
        let mut candidate = guard.clients.clone();
        candidate[pos] = updated;
        save_locked(&guard.path, &candidate)?;
        guard.clients = candidate;
        Ok(())
    }

    /// Rimuove il client `name`, con scrittura atomica.
    pub fn delete(&self, name: &str) -> Result<(), StoreError> {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(msg) = guard.poisoned.clone() {
            return Err(StoreError::Io(msg));
        }
        if let Err(msg) = check_disk_version(&guard.path) {
            guard.poisoned = Some(msg.clone());
            return Err(StoreError::Io(msg));
        }
        let pos = guard.clients.iter().position(|c| c.name == name);
        let Some(pos) = pos else {
            return Err(StoreError::NotFound);
        };
        let mut candidate = guard.clients.clone();
        candidate.remove(pos);
        save_locked(&guard.path, &candidate)?;
        guard.clients = candidate;
        Ok(())
    }
}

/// Se il file esiste ma non è versione 1, restituisce il motivo per non
/// sovrascriverlo; `Ok` se assente o versione 1.
fn check_disk_version(path: &Path) -> Result<(), String> {
    let content = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
        Ok(content) => content,
    };
    match serde_json::from_str::<StoreFile>(&content) {
        Ok(data) if data.version == STORE_VERSION => Ok(()),
        Ok(_) => Err(unsupported_schema_message()),
        Err(_) => {
            let ver = serde_json::from_str::<serde_json::Value>(&content)
                .ok()
                .and_then(|v| v.get("version").and_then(|x| x.as_u64()));
            match ver {
                Some(v) if u64::from(STORE_VERSION) == v => {
                    Err("client registry unreadable".to_owned())
                }
                _ => Err(unsupported_schema_message()),
            }
        }
    }
}

/// Scrive il registro in modo atomico (`<file>.tmp` + `rename`).
fn save_locked(path: &Path, clients: &[Client]) -> Result<(), StoreError> {
    let mut sorted = clients.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let data = StoreFile {
        version: STORE_VERSION,
        clients: sorted,
    };
    let json = serde_json::to_string_pretty(&data).map_err(|e| StoreError::Io(e.to_string()))?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| StoreError::Io(format!("cannot create {}: {e}", parent.display())))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| StoreError::Io(format!("cannot write {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_client() -> Client {
        Client {
            name: "client-01".to_owned(),
            agent: "default".to_owned(),
            host: "192.168.1.10".to_owned(),
            user: None,
            port: None,
            key_file: None,
            strict_host_key: None,
            root: None,
            etc_portage: None,
            vdb: None,
            edb: None,
            portuale_dir: None,
            ssh_args: None,
            portuale_binary: None,
            timeout: None,
            max_clock_skew: None,
            require_ledger_match: false,
            note: None,
            last_check: None,
        }
    }

    fn fields(errs: &[FieldError]) -> Vec<&'static str> {
        errs.iter().map(|e| e.field).collect()
    }

    #[test]
    fn name_accepts_lowercase_and_dash() {
        for name in ["client-01", "a", "0abc", "my-client-2", "x_y-z"] {
            let mut c = minimal_client();
            c.name = name.to_owned();
            assert_eq!(validate(&c), Ok(()), "nome {name:?} deve passare");
        }
    }

    #[test]
    fn name_rejects_uppercase_space_and_empty() {
        for name in ["Client", "client 01", "", "CLIENT-01", "client/01"] {
            let mut c = minimal_client();
            c.name = name.to_owned();
            let errs = validate(&c).expect_err(format!("nome {name:?} deve fallire").as_str());
            assert!(
                fields(&errs).contains(&"name"),
                "nome {name:?}: manca l'errore su `name`: {errs:?}"
            );
        }
    }

    #[test]
    fn host_rejects_leading_dash() {
        let mut c = minimal_client();
        c.host = "-example.com".to_owned();
        let errs = validate(&c).expect_err("host con - iniziale deve fallire");
        assert!(fields(&errs).contains(&"host"), "{errs:?}");
        // Il punto iniziale e' vietato allo stesso modo.
        c.host = ".example.com".to_owned();
        let errs = validate(&c).expect_err("host con . iniziale deve fallire");
        assert!(fields(&errs).contains(&"host"), "{errs:?}");
    }

    #[test]
    fn host_rejects_space_and_slash() {
        for host in ["exa mple.com", "host/name", "a/b", "con spazio"] {
            let mut c = minimal_client();
            c.host = host.to_owned();
            let errs = validate(&c).expect_err(format!("host {host:?} deve fallire").as_str());
            assert!(
                fields(&errs).contains(&"host"),
                "host {host:?}: manca l'errore su `host`: {errs:?}"
            );
        }
    }

    #[test]
    fn user_rejects_uppercase() {
        let mut c = minimal_client();
        c.user = Some("Root".to_owned());
        let errs = validate(&c).expect_err("utente maiuscolo deve fallire");
        assert!(fields(&errs).contains(&"user"), "{errs:?}");
        // Il valore minuscolo corrispondente passa.
        c.user = Some("root".to_owned());
        assert_eq!(validate(&c), Ok(()));
    }

    #[test]
    fn port_zero_is_rejected() {
        let mut c = minimal_client();
        c.port = Some(0);
        let errs = validate(&c).expect_err("porta 0 deve fallire");
        assert!(fields(&errs).contains(&"port"), "{errs:?}");
        c.port = Some(22);
        assert_eq!(validate(&c), Ok(()));
    }

    #[test]
    fn key_file_must_be_absolute() {
        let mut c = minimal_client();
        c.key_file = Some("relative/key".to_owned());
        let errs = validate(&c).expect_err("percorso relativo deve fallire");
        assert!(fields(&errs).contains(&"key_file"), "{errs:?}");
        c.key_file = Some("/root/.ssh/id_ed25519".to_owned());
        assert_eq!(validate(&c), Ok(()));
    }

    #[test]
    fn key_file_rejects_newline() {
        let mut c = minimal_client();
        c.key_file = Some("/tmp/a\nb".to_owned());
        let errs = validate(&c).expect_err("newline nel percorso deve fallire");
        assert!(fields(&errs).contains(&"key_file"), "{errs:?}");
        assert!(
            errs.iter().any(|e| !e.message.is_empty()),
            "il messaggio non deve essere vuoto: {errs:?}"
        );
    }

    #[test]
    fn placement_parse_roundtrip() {
        let p = Placement::parse("server:/x").expect("server:/x deve passare");
        assert_eq!(p.side, Side::Server);
        assert_eq!(p.path, "/x");
        assert_eq!(p.to_string(), "server:/x");
        let q = Placement::parse("client:/etc/portage").expect("client: deve passare");
        assert_eq!(q.side, Side::Client);
        assert_eq!(q.to_string(), "client:/etc/portage");
    }

    #[test]
    fn placement_rejects_unknown_side() {
        assert!(Placement::parse("foo:/x").is_err());
        assert!(Placement::parse("nocolon").is_err());
        assert!(Placement::parse("Server:/x").is_err());
    }

    #[test]
    fn ssh_args_rejects_newline() {
        let mut c = minimal_client();
        c.ssh_args = Some("-o A=b\n-o C=d".to_owned());
        let errs = validate(&c).expect_err("newline negli ssh_args deve fallire");
        assert!(fields(&errs).contains(&"ssh_args"), "{errs:?}");
        c.ssh_args = Some("-o A=b".to_owned());
        assert_eq!(validate(&c), Ok(()));
    }

    #[test]
    fn timeout_range() {
        for bad in [Some(0), Some(601), Some(6000)] {
            let mut c = minimal_client();
            c.timeout = bad;
            let errs = validate(&c).expect_err(format!("timeout {bad:?} deve fallire").as_str());
            assert!(fields(&errs).contains(&"timeout"), "{bad:?}: {errs:?}");
        }
        for good in [Some(1), Some(60), Some(600)] {
            let mut c = minimal_client();
            c.timeout = good;
            assert_eq!(validate(&c), Ok(()), "timeout {good:?} deve passare");
        }
        // Anche lo scarto dell'orologio ha un intervallo: 0 e 86400 passano.
        let mut c = minimal_client();
        c.max_clock_skew = Some(86401);
        let errs = validate(&c).expect_err("skew 86401 deve fallire");
        assert!(fields(&errs).contains(&"max_clock_skew"), "{errs:?}");
        c.max_clock_skew = Some(0);
        assert_eq!(validate(&c), Ok(()));
        c.max_clock_skew = Some(86400);
        assert_eq!(validate(&c), Ok(()));
    }

    #[test]
    fn valid_minimal_client_has_no_errors() {
        assert_eq!(validate(&minimal_client()), Ok(()));
    }

    #[test]
    fn all_errors_are_reported_together() {
        let mut c = minimal_client();
        c.name = "BAD NAME".to_owned();
        c.host = "not ok/host".to_owned();
        let errs = validate(&c).expect_err("due campi sbagliati devono fallire");
        assert_eq!(errs.len(), 2, "attesi 2 errori, avuti {errs:?}");
        let got = fields(&errs);
        assert!(got.contains(&"name"), "{errs:?}");
        assert!(got.contains(&"host"), "{errs:?}");
    }

    fn store_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "ponte-clients-{}-{}-{tag}.json",
            std::process::id(),
            nanos
        ))
    }

    fn client_named(name: &str, host: &str) -> Client {
        let mut c = minimal_client();
        c.name = name.to_owned();
        c.host = host.to_owned();
        c
    }

    fn tmp_for(path: &std::path::Path) -> PathBuf {
        PathBuf::from(format!("{}.tmp", path.display()))
    }

    #[test]
    fn empty_when_file_missing() {
        let path = store_path("missing");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        assert_eq!(store.list(), Vec::new(), "registro vuoto atteso");
        assert_eq!(store.get("client-01"), None);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn create_then_get() {
        let path = store_path("get");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        let c = client_named("client-01", "192.168.1.10");
        assert_eq!(store.create(c.clone()), Ok(()));
        let got = store.get("client-01").expect("deve esistere");
        assert_eq!(got.name, "client-01");
        assert_eq!(got.host, "192.168.1.10");
        assert_eq!(store.list().len(), 1);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn duplicate_name_is_rejected() {
        let path = store_path("dup");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        assert_eq!(store.create(client_named("dup-01", "10.0.0.1")), Ok(()));
        assert_eq!(
            store.create(client_named("dup-01", "10.0.0.2")),
            Err(StoreError::Duplicate)
        );
        assert_eq!(store.list().len(), 1, "il duplicato non si aggiunge");
        assert_eq!(
            store.get("dup-01").expect("presente").host,
            "10.0.0.1",
            "il primo resta"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn update_unknown_is_not_found() {
        let path = store_path("upd-missing");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        assert_eq!(
            store.update("nope", client_named("nope", "10.0.0.9")),
            Err(StoreError::NotFound)
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn delete_removes_from_file() {
        let path = store_path("del");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        assert_eq!(store.create(client_named("a-01", "10.0.0.1")), Ok(()));
        assert_eq!(store.create(client_named("b-01", "10.0.0.2")), Ok(()));
        assert_eq!(store.delete("a-01"), Ok(()));
        assert_eq!(store.get("a-01"), None);
        assert_eq!(store.list().len(), 1);
        let raw = std::fs::read_to_string(&path).expect("file del registro");
        assert!(!raw.contains("a-01"), "il nome eliminato sparisce: {raw}");
        assert!(raw.contains("b-01"), "l'altro resta: {raw}");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn write_is_atomic_no_tmp_left() {
        let path = store_path("atomic");
        let _ = std::fs::remove_file(&path);
        let tmp = tmp_for(&path);
        let _ = std::fs::remove_file(&tmp);
        // Un `.tmp` residuo deve sparire con la scrittura: una scrittura
        // diretta su `path` senza tmp+rename lo lascerebbe lì.
        std::fs::write(&tmp, b"stale").expect("tmp residuo");
        let store = ClientStore::open(&path);
        assert_eq!(store.create(client_named("atom-01", "10.0.0.3")), Ok(()));
        assert!(path.is_file(), "il registro esiste dopo create");
        assert!(!tmp.exists(), "nessun .tmp dopo la scrittura riuscita");
        let raw = std::fs::read_to_string(&path).expect("registro su disco dopo create");
        assert!(raw.contains("10.0.0.3"), "l'host creato è su disco: {raw}");
        // Stesso controllo per l'update: residuo + verifica di persistenza.
        std::fs::write(&tmp, b"stale").expect("tmp residuo");
        let mut c = client_named("atom-01", "10.0.0.4");
        c.note = Some("nota".to_owned());
        assert_eq!(store.update("atom-01", c), Ok(()));
        assert!(!tmp.exists(), "nessun .tmp dopo update: {}", tmp.display());
        // L'update deve persistere su disco, non solo in memoria.
        let raw = std::fs::read_to_string(&path).expect("registro su disco dopo update");
        assert!(raw.contains("10.0.0.4"), "il nuovo host è su disco: {raw}");
        assert!(!raw.contains("10.0.0.3"), "il vecchio host sparisce: {raw}");
        assert!(raw.contains("nota"), "la nota è su disco: {raw}");
        drop(store);
        let again = ClientStore::open(&path);
        assert_eq!(
            again.get("atom-01").expect("atom-01").host,
            "10.0.0.4",
            "l'update persiste dopo la riapertura"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn unknown_schema_version_is_not_overwritten() {
        let path = store_path("unknown-ver");
        let _ = std::fs::remove_file(&path);
        let before = r#"{"version":99,"clients":[]}"#.to_owned();
        std::fs::write(&path, &before).expect("file finto");
        let store = ClientStore::open(&path);
        let err = store
            .create(client_named("new-01", "10.0.0.5"))
            .expect_err("versione ignota: create deve fallire");
        assert_eq!(
            err,
            StoreError::Io("versione dello schema non supportata".to_owned()),
            "messaggio esatto: {err:?}"
        );
        let after = std::fs::read_to_string(&path).expect("file intatto");
        assert_eq!(after, before, "byte per byte uguale");
        assert!(!tmp_for(&path).exists(), "nessun .tmp dopo il rifiuto");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_client_is_not_written() {
        let path = store_path("invalid");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
        let store = ClientStore::open(&path);
        let mut bad = client_named("BAD NAME", "10.0.0.6");
        bad.host = "not ok/host".to_owned();
        let err = store.create(bad).expect_err("invalido deve fallire");
        match err {
            StoreError::Invalid(errs) => {
                assert!(errs.iter().any(|e| e.field == "name"), "{errs:?}");
                assert!(errs.iter().any(|e| e.field == "host"), "{errs:?}");
            }
            other => panic!("atteso Invalid, avuto {other:?}"),
        }
        assert!(!path.exists(), "nessun file dopo un create invalido");
    }

    #[test]
    fn reload_after_reopen_has_same_clients() {
        let path = store_path("reload");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        assert_eq!(store.create(client_named("r-01", "10.0.0.7")), Ok(()));
        assert_eq!(store.create(client_named("r-02", "10.0.0.8")), Ok(()));
        drop(store);
        let again = ClientStore::open(&path);
        let names: Vec<String> = again.list().iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, vec!["r-01".to_owned(), "r-02".to_owned()]);
        assert_eq!(again.get("r-01").expect("r-01").host, "10.0.0.7");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn list_is_sorted_by_name() {
        let path = store_path("sorted");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        for (n, h) in [
            ("zeta-01", "10.0.0.9"),
            ("alfa-01", "10.0.0.1"),
            ("medio-01", "10.0.0.5"),
        ] {
            assert_eq!(store.create(client_named(n, h)), Ok(()), "create {n}");
        }
        let names: Vec<String> = store.list().iter().map(|c| c.name.clone()).collect();
        assert_eq!(
            names,
            vec![
                "alfa-01".to_owned(),
                "medio-01".to_owned(),
                "zeta-01".to_owned()
            ]
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn no_secret_fields_in_json() {
        let path = store_path("secrets");
        let _ = std::fs::remove_file(&path);
        let store = ClientStore::open(&path);
        let mut c = client_named("sec-01", "10.0.0.11");
        c.key_file = Some("/root/.ssh/id_ed25519".to_owned());
        assert_eq!(store.create(c), Ok(()));
        let raw = std::fs::read_to_string(&path).expect("registro su disco");
        assert!(
            raw.contains("\"key_file\"") && raw.contains("/root/.ssh/id_ed25519"),
            "il percorso della chiave resta nel JSON: {raw}"
        );
        assert!(
            !raw.to_lowercase().contains("password"),
            "nessun campo password: {raw}"
        );
        assert!(
            !raw.contains("BEGIN") && !raw.to_lowercase().contains("private"),
            "nessun materiale di chiave nel JSON: {raw}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("JSON valido");
        let first = parsed["clients"][0].as_object().expect("client nel JSON");
        assert_eq!(first["key_file"].as_str(), Some("/root/.ssh/id_ed25519"));
        assert!(first.get("password").is_none(), "{first:?}");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
    }

    #[test]
    fn failed_write_does_not_mutate_memory() {
        let path = store_path("fail-mem");
        let _ = std::fs::remove_file(&path);
        let tmp = tmp_for(&path);
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_dir_all(&tmp);
        let store = ClientStore::open(&path);
        assert_eq!(store.create(client_named("keep-01", "10.0.0.1")), Ok(()));
        // `<path>.tmp` come directory: la scrittura atomica fallisce.
        std::fs::create_dir(&tmp).expect("tmp come directory");
        // `create` fallita non resta in memoria: il retry deve riuscire,
        // non dare `Duplicate`.
        let err = store
            .create(client_named("new-01", "10.0.0.2"))
            .expect_err("create con disco non scrivibile deve fallire");
        assert!(matches!(err, StoreError::Io(_)), "atteso Io, avuto {err:?}");
        assert_eq!(
            store.get("new-01"),
            None,
            "il client fallito non è in memoria"
        );
        assert!(
            store.get("keep-01").is_some(),
            "quello buono resta in memoria"
        );
        // `update` fallito non muta la memoria.
        let err = store
            .update("keep-01", client_named("keep-01", "10.0.0.99"))
            .expect_err("update con disco non scrivibile deve fallire");
        assert!(matches!(err, StoreError::Io(_)), "atteso Io, avuto {err:?}");
        assert_eq!(
            store.get("keep-01").expect("keep-01 resta").host,
            "10.0.0.1",
            "l'host vecchio resta dopo l'update fallito"
        );
        // `delete` fallito non rimuove dalla memoria.
        let err = store
            .delete("keep-01")
            .expect_err("delete con disco non scrivibile deve fallire");
        assert!(matches!(err, StoreError::Io(_)), "atteso Io, avuto {err:?}");
        assert!(
            store.get("keep-01").is_some(),
            "il client resta dopo il delete fallito"
        );
        // Via la directory: il retry riesce, la memoria era intatta.
        std::fs::remove_dir(&tmp).expect("pulizia tmp");
        assert_eq!(
            store.create(client_named("new-01", "10.0.0.2")),
            Ok(()),
            "il retry dopo il fallimento riesce"
        );
        assert_eq!(store.get("new-01").expect("new-01").host, "10.0.0.2");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(tmp_for(&path));
        let _ = std::fs::remove_dir_all(tmp_for(&path));
    }
}
