//! Registro dei client remoti: modello e validazione pura (P52, fetta S01).
//!
//! Solo tipi e `validate`: nessuna I/O, nessun comando, nessuna lettura di
//! chiavi. La scrittura su file arriva con la fetta S02.

use std::fmt::Display;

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
}
