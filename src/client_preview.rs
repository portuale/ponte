//! Anteprima di un aggiornamento su un client (P62): lettura di quello che
//! `mrg --pretend --remote-hostname=…` stampa.
//!
//! Il comando non ha `--json` (l'allowlist dell'agent non lo ammette): si
//! leggono le righe `[binary …] categoria/pacchetto-versione` e
//! `would ship N unit(s)`. Una riga non riconosciuta non va persa, perché la
//! pagina mostra anche il log intero.

/// Una riga del piano.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Lettere di stato tra le parentesi (`U`, `N`, `NS`, `rR`, …).
    pub code: String,
    pub cp: String,
    /// Versione installata sul client, `—` se non ce n'è.
    pub from: String,
    pub to: String,
}

/// Il piano letto dal log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preview {
    pub rows: Vec<Row>,
    /// Pacchetti che un'esecuzione vera manderebbe al client; `None` se
    /// l'anteprima non è arrivata in fondo.
    pub units: Option<u32>,
}

/// Legge il log di un'anteprima (ANSI e `\r` ignorati).
pub fn parse(log: &str) -> Preview {
    let cleaned = crate::ansi::strip_ansi(log).replace('\r', "");
    let mut preview = Preview::default();
    for line in cleaned.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("would ship ") {
            preview.units = rest.split_whitespace().next().and_then(|n| n.parse().ok());
        } else if let Some(row) = parse_row(line) {
            preview.rows.push(row);
        }
    }
    preview
}

fn parse_row(line: &str) -> Option<Row> {
    let (head, tail) = line.strip_prefix('[')?.split_once(']')?;
    let mut words = head.split_whitespace();
    if !matches!(words.next()?, "binary" | "ebuild") {
        return None;
    }
    let code: String = words.collect();
    let mut tail = tail.split_whitespace();
    let atom = tail.next()?;
    let (cp, to) = split_cpv(atom.split(':').next()?)?;
    // `[1.0]` o `[1.0:2::repo, …]` subito dopo: le versioni installate.
    let from = tail
        .next()
        .and_then(|w| w.strip_prefix('['))
        .map(|w| w.trim_end_matches([']', ',']))
        .and_then(|w| w.split(':').next())
        .filter(|w| !w.is_empty());
    Some(Row {
        code,
        cp: cp.to_owned(),
        from: from.unwrap_or("—").to_owned(),
        to: to.to_owned(),
    })
}

/// `categoria/nome-1.2-r1` in `(categoria/nome, 1.2-r1)`.
pub(crate) fn split_cpv(cpv: &str) -> Option<(&str, &str)> {
    let bytes = cpv.as_bytes();
    let at = (1..bytes.len())
        .find(|&i| bytes[i - 1] == b'-' && bytes[i].is_ascii_digit() && is_version(&cpv[i..]))?;
    let cp = &cpv[..at - 1];
    cp.contains('/').then_some((cp, &cpv[at..]))
}

/// Una versione, con l'eventuale revisione e il numero di build che
/// `portuale` aggiunge ai binari (`5.3_p20-r1-1`): niente altri `-`.
fn is_version(text: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut parts = text.split('-');
    let _base = parts.next();
    let rest: Vec<&str> = parts.collect();
    let revision = |s: &str| s.strip_prefix('r').is_some_and(number);
    match rest.as_slice() {
        [] => true,
        [one] => revision(one) || number(one),
        [rev, build] => revision(rev) && number(build),
        _ => false,
    }
}

/// What the newest successful preview of `client` would install, by
/// `cat/pn`: the plan the installed list is compared with (P64).
pub fn latest_planned(
    jobs: &crate::jobs::JobManager,
    client: &str,
) -> std::collections::HashMap<String, Vec<String>> {
    let mut planned: std::collections::HashMap<String, Vec<String>> = Default::default();
    let newest = jobs.list().into_iter().rev().find(|j| {
        j.kind == "client-preview"
            && j.status == crate::jobs::Status::Done
            && j.target_host.as_deref() == Some(client)
    });
    let Some(bytes) = newest
        .and_then(|j| jobs.log_path(&j.id))
        .and_then(|p| std::fs::read(p).ok())
    else {
        return planned;
    };
    for row in parse(&String::from_utf8_lossy(&bytes)).rows {
        planned.entry(row.cp).or_default().push(row.to);
    }
    planned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_units_are_read() {
        let log = "Remote: client-01\n>>> Remote preflight client-01: ok\n\
            [binary     U  ] dev-lang/python-3.12.2-r1:3.12::gentoo [3.12.1:3.12::gentoo] USE=\"a\"\n\
            \u{1b}[32m[binary  N     ]\u{1b}[0m x11-libs/gtk+-3.24.0 to /srv/root/\r\n\
            would ship 2 unit(s)\n";
        let p = parse(log);
        assert_eq!(p.units, Some(2));
        let got: Vec<(&str, &str, &str, &str)> = p
            .rows
            .iter()
            .map(|r| {
                (
                    r.code.as_str(),
                    r.cp.as_str(),
                    r.from.as_str(),
                    r.to.as_str(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("U", "dev-lang/python", "3.12.1", "3.12.2-r1"),
                ("N", "x11-libs/gtk+", "—", "3.24.0"),
            ]
        );
    }

    /// Righe stampate da `portuale emerge -p` con pacchetti binari.
    #[test]
    fn binary_rows_keep_revision_and_build_number() {
        let p = parse(
            "[binary   Rg   ] app-shells/bash-5.3_p20-r1-1 \n[binary   Rg   ] dev-lang/python-3.15.3-2 \n",
        );
        let got: Vec<(&str, &str)> = p
            .rows
            .iter()
            .map(|r| (r.cp.as_str(), r.to.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("app-shells/bash", "5.3_p20-r1-1"),
                ("dev-lang/python", "3.15.3-2"),
            ]
        );
    }

    #[test]
    fn other_lines_are_not_rows() {
        let p = parse("[blocks B ] <dev-libs/a-1\n[nomerge ] x\nbinary dev-libs/a-1\n");
        assert!(p.rows.is_empty(), "{p:?}");
        assert_eq!(p.units, None);
    }
}
