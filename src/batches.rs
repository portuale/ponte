//! Lotti multi-host: un job per client, in sequenza (P55).
//!
//! Un lotto e` un elenco di job (`BatchItem`) salvato in
//! `batches/<id>.json`; lo stato non si salva, si calcola dai job.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ulid::Ulid;

use crate::clients::Client;
use crate::jobs::{JobManager, Status};

/// Un job del lotto: l'host e il suo job.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BatchItem {
    pub client: String,
    pub job_id: String,
}

/// Un lotto: un job per client, creati tutti subito.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Batch {
    pub id: String,
    pub created_at: u64,
    pub kind: String,
    pub stop_on_error: bool,
    pub items: Vec<BatchItem>,
}

/// Stato calcolato dai job; `Interrupted` quando un job non esiste piu`
/// (riavvio: i job sono solo in memoria).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

/// Gestore dei lotti sopra un [`JobManager`] con `max_jobs = 1`.
#[derive(Debug, Clone)]
pub struct BatchManager {
    jobs: JobManager,
    dir: PathBuf,
    batches: Arc<Mutex<HashMap<String, Batch>>>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn batch_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// Scrive il lotto in modo atomico (`<id>.json.tmp` + rename).
fn save_batch(dir: &Path, batch: &Batch) -> Result<(), String> {
    if let Err(e) = std::fs::create_dir_all(dir) {
        return Err(format!("cannot create {}: {e}", dir.display()));
    }
    let path = batch_path(dir, &batch.id);
    let json =
        serde_json::to_string_pretty(batch).map_err(|e| format!("cannot encode batch: {e}"))?;
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Carica i lotti gia` su disco (riavvio: i job non ci sono piu`).
fn load_batches(dir: &Path) -> HashMap<String, Batch> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(batch) = serde_json::from_str::<Batch>(&content) {
            out.insert(batch.id.clone(), batch);
        }
    }
    out
}

/// Applica «ferma il lotto al primo errore»: se un job fallito appartiene
/// a un lotto con `stop_on_error`, i job ancora `Queued` dello stesso
/// lotto vengono annullati. Un lotto con `stop_on_error` spento non
/// tocca gli altri job.
fn enforce_stop_on_error(jobs: &JobManager, batches: &Mutex<HashMap<String, Batch>>) {
    let snapshot: Vec<Batch> = match batches.lock() {
        Ok(guard) => guard.values().cloned().collect(),
        Err(poisoned) => poisoned.into_inner().values().cloned().collect(),
    };
    for batch in snapshot {
        let mut failed = false;
        for item in &batch.items {
            if let Some(job) = jobs.get(&item.job_id)
                && job.status == Status::Failed
            {
                failed = true;
                break;
            }
        }
        if batch.stop_on_error && failed {
            for item in &batch.items {
                if let Some(job) = jobs.get(&item.job_id)
                    && job.status == Status::Queued
                {
                    jobs.cancel(&item.job_id);
                }
            }
        }
    }
}

impl BatchManager {
    /// Apre la directory dei lotti, ricarica i file esistenti e installa
    /// l'aggancio di fine job per «ferma al primo errore».
    pub fn new(jobs: JobManager, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let batches = Arc::new(Mutex::new(load_batches(&dir)));
        let out = Self {
            jobs: jobs.clone(),
            dir,
            batches: batches.clone(),
        };
        let jobs_hook = jobs.clone();
        jobs.set_on_finish(move || {
            enforce_stop_on_error(&jobs_hook, &batches);
        });
        out
    }

    /// Riesegue il controllo di «ferma al primo errore» (usato da
    /// `AppState` insieme all'invalidazione della cache).
    pub fn handle_finish(&self) {
        enforce_stop_on_error(&self.jobs, &self.batches);
    }

    /// Inserisce o sostituisce un lotto nella mappa.
    fn insert(&self, batch: Batch) {
        match self.batches.lock() {
            Ok(mut guard) => {
                guard.insert(batch.id.clone(), batch);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(batch.id.clone(), batch);
            }
        }
    }

    /// Toglie un lotto dalla mappa (rollback quando il salvataggio fallisce).
    fn remove(&self, id: &str) {
        match self.batches.lock() {
            Ok(mut guard) => {
                guard.remove(id);
            }
            Err(poisoned) => {
                poisoned.into_inner().remove(id);
            }
        }
    }

    /// Crea tutti i job subito, uno per client in ordine, ciascuno col
    /// proprio argv (ogni client ha il proprio `etc-portage`).
    pub fn start(
        &self,
        kind: &str,
        program: &[String],
        clients: &[Client],
        atoms: &[String],
        flags: impl Into<crate::remote::RunFlags>,
        stop_on_error: bool,
    ) -> Result<Batch, String> {
        if clients.is_empty() {
            return Err("no clients in batch".to_owned());
        }
        if atoms.is_empty() {
            return Err("no atoms in batch".to_owned());
        }
        let flags = flags.into();
        let mut argvs: Vec<Vec<String>> = Vec::with_capacity(clients.len());
        for client in clients {
            let argv = crate::remote::install_argv(program, client, atoms, flags)?;
            argvs.push(argv);
        }
        let id = Ulid::generate().to_string();
        let created_at = now_secs();
        // Registra subito il lotto (id + `stop_on_error`) cosi` un job che
        // fallisce subito su runtime multi-thread trova il lotto nella
        // mappa; gli `items` si completano via via che i job vengono creati.
        self.insert(Batch {
            id: id.clone(),
            created_at,
            kind: kind.to_owned(),
            stop_on_error,
            items: Vec::new(),
        });
        let mut items = Vec::with_capacity(clients.len());
        for (client, argv) in clients.iter().zip(argvs) {
            // S43: ogni job corre sull'agent del proprio client (corsia
            // dedicata); `default` resta senza nome (`None` significa
            // l'agent `default` quando è configurato, altrimenti qui),
            // così i lotti senza agent nominati corrono dove correvano.
            let job_id = if client.agent == "default" {
                self.jobs.create_remote(
                    kind.to_owned(),
                    argv,
                    Some(client.name.clone()),
                    Some(id.clone()),
                )
            } else {
                self.jobs.create_remote_with_agent(
                    kind.to_owned(),
                    argv,
                    Some(client.name.clone()),
                    Some(id.clone()),
                    Some(client.agent.clone()),
                )
            };
            items.push(BatchItem {
                client: client.name.clone(),
                job_id,
            });
            self.insert(Batch {
                id: id.clone(),
                created_at,
                kind: kind.to_owned(),
                stop_on_error,
                items: items.clone(),
            });
        }
        let batch = Batch {
            id,
            created_at,
            kind: kind.to_owned(),
            stop_on_error,
            items,
        };
        if let Err(why) = save_batch(&self.dir, &batch) {
            for item in &batch.items {
                self.jobs.cancel(&item.job_id);
            }
            self.remove(&batch.id);
            return Err(why);
        }
        self.insert(batch.clone());
        // Un job puo` essere finito mentre il lotto si registrava:
        // ricontrolla «ferma al primo errore» a registrazione completa.
        enforce_stop_on_error(&self.jobs, &self.batches);
        Ok(batch)
    }

    /// Un lotto per id, se caricato (anche dopo un riavvio).
    pub fn get(&self, id: &str) -> Option<Batch> {
        match self.batches.lock() {
            Ok(guard) => guard.get(id).cloned(),
            Err(poisoned) => poisoned.into_inner().get(id).cloned(),
        }
    }

    /// Tutti i lotti, dal meno recente.
    pub fn list(&self) -> Vec<Batch> {
        let mut out: Vec<Batch> = match self.batches.lock() {
            Ok(guard) => guard.values().cloned().collect(),
            Err(poisoned) => poisoned.into_inner().values().cloned().collect(),
        };
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Annulla i job ancora `Queued` del lotto; il job `Running` segue la
    /// regola «solo SIGINT, attesa illimitata» di `JobManager::cancel`.
    /// Falso per un id sconosciuto.
    pub fn cancel_batch(&self, id: &str) -> bool {
        let batch = match self.batches.lock() {
            Ok(guard) => guard.get(id).cloned(),
            Err(poisoned) => poisoned.into_inner().get(id).cloned(),
        };
        let Some(batch) = batch else {
            return false;
        };
        for item in &batch.items {
            self.jobs.cancel(&item.job_id);
        }
        true
    }

    /// Stato di un lotto per id, se esiste.
    pub fn status(&self, id: &str) -> Option<BatchStatus> {
        self.get(id).map(|b| self.status_of(&b))
    }

    /// Stato calcolato dai job: finche` un job e` `Running` o `Queued` il
    /// lotto e` attivo; quando tutti sono terminali, un `Failed` conta
    /// piu` di un `Cancelled`; job sconosciuti (riavvio) danno
    /// `Interrupted`.
    pub fn status_of(&self, batch: &Batch) -> BatchStatus {
        if batch.items.is_empty() {
            return BatchStatus::Done;
        }
        let mut any_queued = false;
        let mut any_running = false;
        let mut any_failed = false;
        let mut any_cancelled = false;
        for item in &batch.items {
            let Some(job) = self.jobs.get(&item.job_id) else {
                return BatchStatus::Interrupted;
            };
            match job.status {
                Status::Queued => any_queued = true,
                Status::Running => any_running = true,
                Status::Done => {}
                Status::Failed => any_failed = true,
                Status::Cancelled => any_cancelled = true,
            }
        }
        if any_running {
            BatchStatus::Running
        } else if any_queued {
            BatchStatus::Queued
        } else if any_failed {
            BatchStatus::Failed
        } else if any_cancelled {
            BatchStatus::Cancelled
        } else {
            BatchStatus::Done
        }
    }
}
