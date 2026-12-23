//! Costruttore dell'argv `mrg --remote-*` per i client registrati.
//!
//! Solo composizione di stringhe: nessun comando viene eseguito qui e
//! nessun valore del registro raggiunge mai una shell. Ogni opzione esce
//! in un solo token (`--opzione=valore`) così un valore con spazi resta
//! un unico argomento di `execve`.

use crate::clients::{Client, StrictHostKey};
use crate::validate;

/// `--remote-*` di connessione per il client, in ordine fisso.
///
/// Sempre `--remote-hostname=<host>` per primo; poi, solo se presenti,
/// le altre opzioni nell'ordine della definizione di `mrg` usata da ponte.
/// `--remote-require-ledger-match` è una flag nuda, solo se richiesta.
pub fn connection_args(c: &Client) -> Vec<String> {
    let mut out = vec![format!("--remote-hostname={}", c.host)];
    if let Some(user) = &c.user {
        out.push(format!("--remote-user={user}"));
    }
    if let Some(port) = c.port {
        out.push(format!("--remote-port={port}"));
    }
    if let Some(key_file) = &c.key_file {
        out.push(format!("--remote-key-file={key_file}"));
    }
    if let Some(timeout) = c.timeout {
        out.push(format!("--remote-timeout={timeout}"));
    }
    if let Some(strict) = &c.strict_host_key {
        let value = match strict {
            StrictHostKey::AcceptNew => "accept-new",
            StrictHostKey::Yes => "yes",
            StrictHostKey::No => "no",
        };
        out.push(format!("--remote-strict-host-key-checking={value}"));
    }
    if let Some(skew) = c.max_clock_skew {
        out.push(format!("--remote-max-clock-skew={skew}"));
    }
    if let Some(root) = &c.root {
        out.push(format!("--remote-root={root}"));
    }
    if let Some(etc) = &c.etc_portage {
        out.push(format!("--remote-etc-portage={etc}"));
    }
    if let Some(vdb) = &c.vdb {
        out.push(format!("--remote-vdb={vdb}"));
    }
    if let Some(edb) = &c.edb {
        out.push(format!("--remote-edb={edb}"));
    }
    if let Some(dir) = &c.portuale_dir {
        out.push(format!("--remote-portuale-dir={dir}"));
    }
    if let Some(ssh_args) = &c.ssh_args {
        out.push(format!("--remote-ssh-args={ssh_args}"));
    }
    if let Some(binary) = &c.portuale_binary {
        out.push(format!("--remote-portuale-binary={binary}"));
    }
    if c.require_ledger_match {
        out.push("--remote-require-ledger-match".to_owned());
    }
    out
}

/// Le opzioni di un'installazione remota scelte dall'utente.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunFlags {
    pub keep_going: bool,
    /// `--oneshot`: il client non aggiunge gli atomi al suo `@world`.
    pub oneshot: bool,
}

impl From<bool> for RunFlags {
    fn from(keep_going: bool) -> Self {
        Self {
            keep_going,
            oneshot: false,
        }
    }
}

/// L'unico set che un client accetta (portuale #1168).
pub const WORLD: &str = "@world";

/// `program` (`[<portuale>, mrg]`) + installazione binaria remota.
///
/// `program` resta intatto in testa, poi `--getbinpkgonly`, poi
/// [`connection_args`], poi `--keep-going` e `--oneshot` se richiesti, poi
/// gli atomi validati con [`validate::validate_atom`]. Il solo [`WORLD`]
/// diventa l'aggiornamento del set: `--update --deep --newuse @world`.
pub fn install_argv(
    program: &[String],
    c: &Client,
    atoms: &[String],
    flags: impl Into<RunFlags>,
) -> Result<Vec<String>, String> {
    let flags = flags.into();
    let world = atoms.len() == 1 && atoms[0] == WORLD;
    let mut checked = Vec::with_capacity(atoms.len());
    if world {
        checked.push(WORLD.to_owned());
    } else {
        for atom in atoms {
            checked.push(validate::validate_atom(atom)?);
        }
    }
    let mut argv: Vec<String> = program.to_vec();
    argv.push("--getbinpkgonly".to_owned());
    if world {
        argv.extend(["--update", "--deep", "--newuse"].map(str::to_owned));
    }
    argv.extend(connection_args(c));
    if flags.keep_going {
        argv.push("--keep-going".to_owned());
    }
    if flags.oneshot && !world {
        argv.push("--oneshot".to_owned());
    }
    argv.extend(checked);
    Ok(argv)
}

/// L'anteprima di [`install_argv`]: lo stesso comando con `--pretend`, che
/// non scrive sul client e risolve sui suoi pacchetti installati.
pub fn preview_argv(
    program: &[String],
    c: &Client,
    atoms: &[String],
    flags: impl Into<RunFlags>,
) -> Result<Vec<String>, String> {
    let mut argv = install_argv(program, c, atoms, flags)?;
    argv.insert(program.len(), "--pretend".to_owned());
    Ok(argv)
}

/// `program` + `--getbinpkgonly` + connessione: il preflight senza atomi.
///
/// Senza atomi `mrg` fa solo il preflight anche con il flag, che l'allowlist
/// dell'agent pretende per ogni `mrg` diverso dall'elenco degli installati.
///
/// Niente `--remote-binpkg` (quello impacchetta un singolo file) e niente
/// `--pretend` (vedi [`preview_argv`]).
pub fn check_argv(program: &[String], c: &Client) -> Vec<String> {
    let mut argv: Vec<String> = program.to_vec();
    argv.push("--getbinpkgonly".to_owned());
    argv.extend(connection_args(c));
    argv
}

/// `program` + connessione + elenco degli installati remoti.
///
/// Niente `--getbinpkgonly`, niente atomi, niente `--pretend`: il flag
/// `--remote-list-installed` si usa da solo dopo la connessione.
pub fn list_installed_argv(program: &[String], c: &Client) -> Vec<String> {
    let mut argv: Vec<String> = program.to_vec();
    argv.extend(connection_args(c));
    argv.push("--remote-list-installed".to_owned());
    argv
}

/// Cosa togliere da un client (portuale #1167).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    Unmerge,
    Depclean,
}

impl Removal {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unmerge" => Some(Self::Unmerge),
            "depclean" => Some(Self::Depclean),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Unmerge => "unmerge",
            Self::Depclean => "depclean",
        }
    }
}

/// `program` + connessione + `--unmerge`/`--depclean` + atomi.
///
/// `--unmerge` pretende almeno un atomo; nessun set.
pub fn removal_argv(
    program: &[String],
    c: &Client,
    what: Removal,
    atoms: &[String],
    pretend: bool,
) -> Result<Vec<String>, String> {
    if what == Removal::Unmerge && atoms.is_empty() {
        return Err(crate::i18n::t("indica i pacchetti da rimuovere"));
    }
    let mut checked = Vec::with_capacity(atoms.len());
    for atom in atoms {
        checked.push(validate::validate_atom(atom)?);
    }
    let mut argv: Vec<String> = program.to_vec();
    if pretend {
        argv.push("--pretend".to_owned());
    }
    argv.extend(connection_args(c));
    argv.push(format!("--{}", what.name()));
    argv.extend(checked);
    Ok(argv)
}

/// `program` + connessione + lettura del ledger del client (portuale #1169).
pub fn list_ledger_argv(program: &[String], c: &Client) -> Vec<String> {
    let mut argv: Vec<String> = program.to_vec();
    argv.extend(connection_args(c));
    argv.push("--remote-list-ledger".to_owned());
    argv
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{Placement, Side};

    fn minimal(host: &str) -> Client {
        Client {
            name: "client-01".to_owned(),
            agent: "default".to_owned(),
            host: host.to_owned(),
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

    fn full() -> Client {
        Client {
            name: "client-01".to_owned(),
            agent: "default".to_owned(),
            host: "client-01.example.lan".to_owned(),
            user: Some("root".to_owned()),
            port: Some(2222),
            key_file: Some("/root/.ssh/id_ed25519".to_owned()),
            strict_host_key: Some(StrictHostKey::AcceptNew),
            root: Some("/".to_owned()),
            etc_portage: Some(Placement {
                side: Side::Server,
                path: "/srv/etc-portage".to_owned(),
            }),
            vdb: Some(Placement {
                side: Side::Server,
                path: "/srv/vdb".to_owned(),
            }),
            edb: Some(Placement {
                side: Side::Server,
                path: "/srv/edb".to_owned(),
            }),
            portuale_dir: Some("/opt/portuale".to_owned()),
            ssh_args: Some("-o A=b".to_owned()),
            portuale_binary: Some("/usr/bin/portuale".to_owned()),
            timeout: Some(30),
            max_clock_skew: Some(60),
            require_ledger_match: true,
            note: None,
            last_check: None,
        }
    }

    fn program() -> Vec<String> {
        vec!["/usr/bin/portuale".to_owned(), "mrg".to_owned()]
    }

    #[test]
    fn minimal_client_only_hostname() {
        let args = connection_args(&minimal("client-01.example.lan"));
        assert_eq!(args, vec!["--remote-hostname=client-01.example.lan"]);
    }

    #[test]
    fn full_client_emits_every_option_once_in_fixed_order() {
        let args = connection_args(&full());
        assert_eq!(
            args,
            vec![
                "--remote-hostname=client-01.example.lan",
                "--remote-user=root",
                "--remote-port=2222",
                "--remote-key-file=/root/.ssh/id_ed25519",
                "--remote-timeout=30",
                "--remote-strict-host-key-checking=accept-new",
                "--remote-max-clock-skew=60",
                "--remote-root=/",
                "--remote-etc-portage=server:/srv/etc-portage",
                "--remote-vdb=server:/srv/vdb",
                "--remote-edb=server:/srv/edb",
                "--remote-portuale-dir=/opt/portuale",
                "--remote-ssh-args=-o A=b",
                "--remote-portuale-binary=/usr/bin/portuale",
                "--remote-require-ledger-match",
            ]
        );
    }

    #[test]
    fn values_with_spaces_stay_one_token() {
        let mut c = minimal("h");
        c.ssh_args = Some("-o A=b".to_owned());
        let args = connection_args(&c);
        assert_eq!(args.len(), 2, "hostname più una sola opzione: {args:?}");
        assert_eq!(args[1], "--remote-ssh-args=-o A=b");
    }

    #[test]
    fn require_ledger_match_is_a_bare_flag() {
        let mut on = minimal("h");
        on.require_ledger_match = true;
        let args = connection_args(&on);
        assert!(
            args.contains(&"--remote-require-ledger-match".to_owned()),
            "flag presente: {args:?}"
        );
        assert!(
            !args
                .iter()
                .any(|a| a.starts_with("--remote-require-ledger-match=")),
            "mai in forma --flag=valore: {args:?}"
        );
        let off = minimal("h");
        assert!(
            !off.require_ledger_match
                && !connection_args(&off)
                    .iter()
                    .any(|a| a.contains("require-ledger-match")),
            "assente quando false"
        );
    }

    #[test]
    fn placement_displayed_as_side_colon_path() {
        let mut c = minimal("h");
        c.etc_portage = Some(Placement {
            side: Side::Client,
            path: "/etc/portage".to_owned(),
        });
        c.vdb = Some(Placement {
            side: Side::Server,
            path: "/srv/vdb".to_owned(),
        });
        let args = connection_args(&c);
        assert!(
            args.contains(&"--remote-etc-portage=client:/etc/portage".to_owned()),
            "{args:?}"
        );
        assert!(
            args.contains(&"--remote-vdb=server:/srv/vdb".to_owned()),
            "{args:?}"
        );
    }

    #[test]
    fn install_argv_has_getbinpkgonly_before_remote_options() {
        let c = minimal("h.example");
        let argv = install_argv(&program(), &c, &["sys-apps/portage".to_owned()], false)
            .expect("atomo valido");
        assert_eq!(argv[0], "/usr/bin/portuale");
        assert_eq!(argv[1], "mrg");
        assert_eq!(argv[2], "--getbinpkgonly", "subito dopo il programma");
        assert_eq!(argv[3], "--remote-hostname=h.example");
        assert_eq!(argv.last().unwrap(), "sys-apps/portage");
    }

    #[test]
    fn keep_going_only_when_requested() {
        let c = minimal("h");
        let atoms = ["sys-apps/portage".to_owned()];
        let with = install_argv(&program(), &c, &atoms, true).expect("valido");
        assert_eq!(
            with,
            vec![
                "/usr/bin/portuale",
                "mrg",
                "--getbinpkgonly",
                "--remote-hostname=h",
                "--keep-going",
                "sys-apps/portage",
            ]
        );
        let without = install_argv(&program(), &c, &atoms, false).expect("valido");
        assert!(
            !without.contains(&"--keep-going".to_owned()),
            "assente senza richiesta: {without:?}"
        );
    }

    #[test]
    fn bad_atom_is_rejected() {
        let c = minimal("h");
        let err = install_argv(&program(), &c, &["; rm -rf /".to_owned()], false)
            .expect_err("atomo con metacaratteri rifiutato");
        assert!(err.contains("invalid atom"), "messaggio utile: {err}");
    }

    #[test]
    fn check_argv_has_no_atoms() {
        let c = full();
        let argv = check_argv(&program(), &c);
        let mut expected = program();
        expected.push("--getbinpkgonly".to_owned());
        expected.extend(connection_args(&c));
        assert_eq!(argv, expected);
        assert!(
            !argv.iter().any(|a| a == "--remote-binpkg"),
            "mai --remote-binpkg nudo: {argv:?}"
        );
    }

    /// Ogni argv remoto deve passare l'allowlist vera dell'agent.
    #[test]
    fn every_remote_argv_passes_the_agent_allowlist() {
        let atoms = ["sys-apps/portage".to_owned()];
        for c in [minimal("h.example"), full()] {
            for argv in [
                check_argv(&program(), &c),
                list_installed_argv(&program(), &c),
                install_argv(&program(), &c, &atoms, false).expect("valido"),
                install_argv(&program(), &c, &atoms, true).expect("valido"),
                preview_argv(&program(), &c, &atoms, true).expect("valido"),
            ] {
                // Le prime due parole sono `portuale mrg`.
                if let Err(refused) = portuale_agent_proto::validate_argv("mrg", &argv[2..], &[]) {
                    panic!("{argv:?}: {refused:?}");
                }
            }
        }
    }

    #[test]
    fn pretend_only_in_the_preview() {
        let c = full();
        let install =
            install_argv(&program(), &c, &["sys-apps/portage".to_owned()], true).expect("valido");
        for argv in [connection_args(&c), install, check_argv(&program(), &c)] {
            assert!(
                !argv
                    .iter()
                    .any(|a| a == "--pretend" || a.starts_with("--pretend=")),
                "nessun --pretend: {argv:?}"
            );
        }
    }

    #[test]
    fn list_installed_argv_has_the_flag_and_no_getbinpkgonly() {
        let c = minimal("h.example");
        let argv = list_installed_argv(&program(), &c);
        assert_eq!(argv[0], "/usr/bin/portuale");
        assert_eq!(argv[1], "mrg");
        assert!(
            argv.contains(&"--remote-list-installed".to_owned()),
            "il flag c'è: {argv:?}"
        );
        assert_eq!(
            argv.last().map(String::as_str),
            Some("--remote-list-installed"),
            "il flag chiude l'argv: {argv:?}"
        );
        assert!(
            !argv.iter().any(|a| a == "--getbinpkgonly"),
            "mai --getbinpkgonly qui: {argv:?}"
        );
    }

    #[test]
    fn list_installed_argv_has_no_atoms_and_no_pretend() {
        let c = full();
        let argv = list_installed_argv(&program(), &c);
        let mut expected = program();
        expected.extend(connection_args(&c));
        expected.push("--remote-list-installed".to_owned());
        assert_eq!(argv, expected, "solo programma + connessione + flag");
        assert!(
            !argv
                .iter()
                .any(|a| a == "--pretend" || a.starts_with("--pretend=")),
            "nessun --pretend: {argv:?}"
        );
    }
}
