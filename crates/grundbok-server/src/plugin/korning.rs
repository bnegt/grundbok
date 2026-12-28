//! Processhantering, livscykel, token och biljetter för Grundbok-plugin (#314).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use grundbok_core::auth::hash_token;
use grundbok_core::{demo, modul, Db, Fel};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::watch;

use super::installera::{self, hamta_installerat, plugin_rot};
use super::manifest::{InstalleratPlugin, PROTOKOLL_VERSION};

/// Högst tre automatiska omstarter efter en krasch.
pub const MAX_OMSTARTER: u32 = 3;
/// Standardtid ett plugin får på sig att skriva sin port på standard ut.
pub const STANDARD_UPPSTART_TIMEOUT: Duration = Duration::from_secs(10);
/// Standardpaus före en automatisk omstart efter krasch.
pub const STANDARD_OMSTART_VANTA: Duration = Duration::from_millis(500);
/// Giltighetstid för en biljett som utfärdats via tjänstetoken.
const TJANST_BILJETT_GILTIGHET: Duration = Duration::from_secs(12 * 60 * 60);

/// Nuvarande körstatus för ett plugin.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Avstangd,
    Startar,
    Kor,
    Fel,
}

/// Publik ögonblicksbild av ett plugins processtillstånd.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginTillstand {
    pub namn: String,
    pub version: String,
    pub status: ProcessStatus,
    pub port: Option<u16>,
    pub omstarter: u32,
    pub fel: Option<String>,
    pub aterstalld_fran: Option<String>,
}

/// Vad som skapade en pluginbiljett, så att biljetten slutar gälla när inloggningen upphör.
#[derive(Debug, Clone)]
pub enum BiljettKalla {
    Session {
        sessionsnyckel_hash: String,
        losenord_hash: String,
    },
    Nyckel {
        nyckel_hash: String,
    },
    Tjanst {
        skapad: Instant,
    },
}

/// En utfärdad pluginbiljett knuten till användare, företag och plugin.
#[derive(Debug, Clone)]
pub struct PluginBiljett {
    pub plugin_namn: String,
    pub foretag_id: i64,
    pub anvandare_id: i64,
    pub kalla: BiljettKalla,
}

impl PluginBiljett {
    pub fn ar_tjanst_utgangen(&self) -> bool {
        match &self.kalla {
            BiljettKalla::Tjanst { skapad } => skapad.elapsed() >= TJANST_BILJETT_GILTIGHET,
            _ => false,
        }
    }
}

struct PluginPost {
    tillstand: PluginTillstand,
    hemlighet: Option<String>,
    token_hash: Option<String>,
    stopp: Option<watch::Sender<bool>>,
}

struct Inre {
    grundbok_url: RwLock<String>,
    processer: Mutex<HashMap<String, PluginPost>>,
    /// `hash_token(plugin_token)` -> `plugin_namn`.
    tokens: RwLock<HashMap<String, String>>,
    /// `hash_token(biljett)` -> `PluginBiljett`.
    biljetter: Mutex<HashMap<String, PluginBiljett>>,
    uppstart_timeout: Duration,
    omstart_vanta: Duration,
    #[cfg(windows)]
    job_objekt: Option<win_job::JobObjekt>,
}

/// Hanterar start, övervakning, omstart, återgång, tokens och biljetter för alla plugin.
#[derive(Clone)]
pub struct PluginHanterare(Arc<Inre>);

impl Default for PluginHanterare {
    fn default() -> Self {
        Self::med_tider(STANDARD_UPPSTART_TIMEOUT, STANDARD_OMSTART_VANTA)
    }
}

impl PluginHanterare {
    /// Skapar en hanterare med anpassade tidsgränser (t.ex. korta tider i tester).
    pub fn med_tider(uppstart_timeout: Duration, omstart_vanta: Duration) -> Self {
        Self(Arc::new(Inre {
            grundbok_url: RwLock::new("http://127.0.0.1:8100".to_string()),
            processer: Mutex::new(HashMap::new()),
            tokens: RwLock::new(HashMap::new()),
            biljetter: Mutex::new(HashMap::new()),
            uppstart_timeout,
            omstart_vanta,
            #[cfg(windows)]
            job_objekt: win_job::JobObjekt::skapa().ok(),
        }))
    }

    /// Sätter basadressen som pluginet får i `GRUNDBOK_URL` och på standard in.
    pub fn satt_grundbok_url(&self, url: impl Into<String>) {
        *self.0.grundbok_url.write().unwrap() = url.into();
    }

    pub fn grundbok_url(&self) -> String {
        self.0.grundbok_url.read().unwrap().clone()
    }

    /// Returnerar pluginnamnet om en Bearer-token tillhör ett körande plugin.
    pub fn verifiera_token_hash(&self, token_hash: &str) -> Option<String> {
        self.0.tokens.read().unwrap().get(token_hash).cloned()
    }

    /// Skapar en slumpad biljett för användare, företag och plugin.
    pub fn skapa_biljett(
        &self,
        plugin_namn: &str,
        foretag_id: i64,
        anvandare_id: i64,
        kalla: BiljettKalla,
    ) -> String {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let biljett = hex::encode(bytes);
        let post = PluginBiljett {
            plugin_namn: plugin_namn.to_string(),
            foretag_id,
            anvandare_id,
            kalla,
        };
        let mut alla = self.0.biljetter.lock().unwrap();
        alla.retain(|_, b| !b.ar_tjanst_utgangen());
        alla.insert(hash_token(&biljett), post);
        biljett
    }

    /// Hämtar metadata för en biljett om den finns.
    pub fn hamta_biljett(&self, biljett: &str) -> Option<PluginBiljett> {
        if biljett.is_empty() {
            return None;
        }
        let alla = self.0.biljetter.lock().unwrap();
        alla.get(&hash_token(biljett)).cloned()
    }

    /// Tar bort alla biljetter knutna till en avslutad webbsession.
    pub fn rensa_sessionsbiljetter(&self, sessionsnyckel_hash: &str) {
        let mut alla = self.0.biljetter.lock().unwrap();
        alla.retain(|_, b| match &b.kalla {
            BiljettKalla::Session { sessionsnyckel_hash: h, .. } => h != sessionsnyckel_hash,
            _ => true,
        });
    }

    /// Hämtar nuvarande processtillstånd för ett plugin.
    pub fn tillstand(&self, namn: &str) -> Option<PluginTillstand> {
        self.0
            .processer
            .lock()
            .unwrap()
            .get(namn)
            .map(|p| p.tillstand.clone())
    }

    /// Hämtar delad hemlighet och lokal port för ett körande plugin (används av proxyn i #315).
    pub fn anslutning(&self, namn: &str) -> Option<(u16, String)> {
        let alla = self.0.processer.lock().unwrap();
        let post = alla.get(namn)?;
        if post.tillstand.status != ProcessStatus::Kor {
            return None;
        }
        Some((post.tillstand.port?, post.hemlighet.clone()?))
    }

    /// Startar alla plugin som är aktiverade i minst ett företag. Ett trasigt plugin
    /// loggas och markeras med fel, men hindrar aldrig Grundbok från att starta.
    pub async fn starta_aktiva(&self, db: &Db, data_dir: &Path) {
        if demo::ar_demokatalog(data_dir) {
            return;
        }
        let namn_lista = match modul::aktiva_pluginnamn(db).await {
            Ok(lista) => lista,
            Err(e) => {
                tracing::warn!("Kunde inte läsa aktiva plugin vid start: {e}");
                return;
            }
        };
        for namn in namn_lista {
            if let Err(e) = self.starta(data_dir, &namn).await {
                tracing::error!("Pluginet '{namn}' kunde inte startas: {e}");
            }
        }
    }

    /// Startar ett installerat plugin. Om en ny version inte går att starta och en tidigare
    /// version finns kvar, återställs den gamla versionen med sin säkerhetskopierade `data/`.
    pub async fn starta(&self, data_dir: &Path, namn: &str) -> Result<PluginTillstand, Fel> {
        let info = hamta_installerat(data_dir, namn)?;

        // Om samma version redan körs behövs ingen omstart.
        if let Some(aktuell) = self.tillstand(namn) {
            if aktuell.status == ProcessStatus::Kor && aktuell.version == info.version {
                return Ok(aktuell);
            }
        }
        self.stoppa(namn);

        self.satt_post(
            namn,
            PluginPost {
                tillstand: PluginTillstand {
                    namn: namn.to_string(),
                    version: info.version.clone(),
                    status: ProcessStatus::Startar,
                    port: None,
                    omstarter: 0,
                    fel: None,
                    aterstalld_fran: None,
                },
                hemlighet: None,
                token_hash: None,
                stopp: None,
            },
        );

        match self.starta_en_gang(data_dir, &info).await {
            Ok(startad) => Ok(self.registrera_och_overvaka(data_dir, info, startad, None, None)),
            Err(forsta_fel) => {
                if let Some(gammal_ver) = info.tidigare_version.clone() {
                    let ny_ver = info.version.clone();
                    tracing::warn!(
                        "Pluginet '{namn}' version {ny_ver} kunde inte starta ({forsta_fel}); återgår till {gammal_ver}"
                    );
                    match installera::rulla_tillbaka(data_dir, namn) {
                        Ok(aterstalld) => match self.starta_en_gang(data_dir, &aterstalld).await {
                            Ok(startad) => {
                                let notis = format!(
                                    "Version {ny_ver} kunde inte starta ({forsta_fel}); återgick till version {}",
                                    aterstalld.version
                                );
                                return Ok(self.registrera_och_overvaka(
                                    data_dir,
                                    aterstalld,
                                    startad,
                                    Some(ny_ver),
                                    Some(notis),
                                ));
                            }
                            Err(andra_fel) => {
                                let msg = format!(
                                    "Version {ny_ver} kunde inte starta ({forsta_fel}) och återgång till {gammal_ver} misslyckades ({andra_fel})"
                                );
                                self.markera_fel(namn, &gammal_ver, 0, msg.clone());
                                return Err(Fel::regel(msg));
                            }
                        },
                        Err(rullfel) => {
                            let msg = format!(
                                "Version {ny_ver} kunde inte starta ({forsta_fel}) och återgång till {gammal_ver} misslyckades ({rullfel})"
                            );
                            self.markera_fel(namn, &ny_ver, 0, msg.clone());
                            return Err(Fel::regel(msg));
                        }
                    }
                }
                let msg = forsta_fel.to_string();
                self.markera_fel(namn, &info.version, 0, msg.clone());
                Err(forsta_fel)
            }
        }
    }

    /// Stoppar ett körande plugin utan automatisk omstart.
    pub fn stoppa(&self, namn: &str) {
        let (stopp, token_hash) = {
            let mut alla = self.0.processer.lock().unwrap();
            if let Some(post) = alla.get_mut(namn) {
                post.tillstand.status = ProcessStatus::Avstangd;
                post.tillstand.port = None;
                post.hemlighet = None;
                (post.stopp.take(), post.token_hash.take())
            } else {
                (None, None)
            }
        };
        if let Some(th) = token_hash {
            self.0.tokens.write().unwrap().remove(&th);
        }
        if let Some(tx) = stopp {
            let _ = tx.send(true);
        }
    }

    /// Stoppar alla körande plugin (anropas vid nedstängning).
    pub fn stoppa_alla(&self) {
        let namn: Vec<String> = self.0.processer.lock().unwrap().keys().cloned().collect();
        for n in namn {
            self.stoppa(&n);
        }
    }

    fn satt_post(&self, namn: &str, post: PluginPost) {
        self.0.processer.lock().unwrap().insert(namn.to_string(), post);
    }

    fn markera_fel(&self, namn: &str, version: &str, omstarter: u32, fel: String) {
        let gammal_token = {
            let mut alla = self.0.processer.lock().unwrap();
            let gammal = alla.get_mut(namn).and_then(|p| p.token_hash.take());
            alla.insert(
                namn.to_string(),
                PluginPost {
                    tillstand: PluginTillstand {
                        namn: namn.to_string(),
                        version: version.to_string(),
                        status: ProcessStatus::Fel,
                        port: None,
                        omstarter,
                        fel: Some(fel),
                        aterstalld_fran: None,
                    },
                    hemlighet: None,
                    token_hash: None,
                    stopp: None,
                },
            );
            gammal
        };
        if let Some(th) = gammal_token {
            self.0.tokens.write().unwrap().remove(&th);
        }
    }

    async fn starta_en_gang(
        &self,
        data_dir: &Path,
        info: &InstalleratPlugin,
    ) -> Result<StartadProcess, Fel> {
        let plugin_dir = plugin_rot(data_dir).join(&info.namn);
        let version_dir = plugin_dir.join(&info.version);
        let data_path = plugin_dir.join("data");
        std::fs::create_dir_all(&data_path)?;
        let bin_path = version_dir.join(&info.startprogram);
        if !bin_path.is_file() {
            return Err(Fel::regel(format!(
                "Startprogrammet '{}' saknas i {}",
                info.startprogram,
                version_dir.display()
            )));
        }

        let token = slumpad_hemlig("gb_plg_");
        let hemlighet = slumpad_hemlig("");
        let token_hash = hash_token(&token);
        let grundbok_url = self.grundbok_url();

        self.0
            .tokens
            .write()
            .unwrap()
            .insert(token_hash.clone(), info.namn.clone());

        let mut cmd = Command::new(&bin_path);
        cmd.current_dir(&version_dir)
            .env("GRUNDBOK_URL", &grundbok_url)
            .env("GRUNDBOK_PLUGIN_DATA", &data_path)
            .env("GRUNDBOK_PLUGIN_NAMN", &info.namn)
            .env("GRUNDBOK_PROTOKOLL", PROTOKOLL_VERSION.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(target_os = "linux")]
        {
            let foralder_pid = std::process::id() as i32;
            // SAFETY: Endast asynksignalsäkra systemanrop (prctl + getppid + _exit).
            unsafe {
                cmd.pre_exec(move || {
                    const PR_SET_PDEATHSIG: i32 = 1;
                    const SIGTERM: usize = 15;
                    if linux_pdeathsig::prctl(PR_SET_PDEATHSIG, SIGTERM, 0, 0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if linux_pdeathsig::getppid() != foralder_pid {
                        linux_pdeathsig::_exit(1);
                    }
                    Ok(())
                });
            }
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.0.tokens.write().unwrap().remove(&token_hash);
                return Err(Fel::regel(format!("Kunde inte starta pluginet '{}': {e}", info.namn)));
            }
        };

        #[cfg(windows)]
        if let Some(job) = &self.0.job_objekt {
            if let Some(handle) = child.raw_handle() {
                if let Err(e) = job.lagg_till(handle) {
                    tracing::warn!("Kunde inte koppla plugin '{}' till Windows Job Object: {e}", info.namn);
                }
            }
        }

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Fel::regel("Kunde inte öppna standard in till pluginet"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Fel::regel("Kunde inte öppna standard ut från pluginet"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Fel::regel("Kunde inte öppna standard fel från pluginet"))?;

        // Samla de sista raderna från stderr i bakgrunden så röret aldrig blir fullt.
        let stderr_buf: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::with_capacity(20)));
        let stderr_clone = stderr_buf.clone();
        tokio::spawn(async move {
            let mut rader = BufReader::new(stderr).lines();
            while let Ok(Some(rad)) = rader.next_line().await {
                let mut q = stderr_clone.lock().unwrap();
                if q.len() >= 20 {
                    q.pop_front();
                }
                q.push_back(rad);
            }
        });

        let startmeddelande = serde_json::json!({
            "protokoll": PROTOKOLL_VERSION,
            "token": token,
            "hemlighet": hemlighet,
            "grundbok_url": grundbok_url,
            "data_dir": data_path,
        });
        let rad = format!("{startmeddelande}\n");
        if let Err(e) = stdin.write_all(rad.as_bytes()).await.and(stdin.flush().await) {
            let _ = child.kill().await;
            self.0.tokens.write().unwrap().remove(&token_hash);
            return Err(Fel::regel(format!("Kunde inte skicka startuppgifter till pluginet: {e}")));
        }

        let mut stdout_rader = BufReader::new(stdout).lines();
        let port_svar = tokio::time::timeout(self.0.uppstart_timeout, stdout_rader.next_line()).await;
        let port = match port_svar {
            Ok(Ok(Some(forsta_rad))) => match tolka_port(&forsta_rad) {
                Ok(p) => p,
                Err(e) => {
                    let _ = child.kill().await;
                    self.0.tokens.write().unwrap().remove(&token_hash);
                    return Err(e);
                }
            },
            Ok(Ok(None)) => {
                let _ = child.wait().await;
                self.0.tokens.write().unwrap().remove(&token_hash);
                let extra = hamta_stderr(&stderr_buf);
                return Err(Fel::regel(format!(
                    "Pluginet avslutades innan det angav en port{extra}"
                )));
            }
            Ok(Err(e)) => {
                let _ = child.kill().await;
                self.0.tokens.write().unwrap().remove(&token_hash);
                return Err(Fel::regel(format!("Kunde inte läsa port från pluginet: {e}")));
            }
            Err(_) => {
                let _ = child.kill().await;
                self.0.tokens.write().unwrap().remove(&token_hash);
                return Err(Fel::regel(format!(
                    "Pluginet svarade inte med en port inom {} sekunder",
                    self.0.uppstart_timeout.as_secs().max(1)
                )));
            }
        };

        // Fortsätt tömma stdout så att barnet aldrig blockerar om det loggar något mer.
        tokio::spawn(async move {
            while let Ok(Some(_)) = stdout_rader.next_line().await {}
        });

        Ok(StartadProcess {
            child,
            stdin,
            port,
            hemlighet,
            token_hash,
            stderr_buf,
        })
    }

    fn registrera_och_overvaka(
        &self,
        data_dir: &Path,
        info: InstalleratPlugin,
        startad: StartadProcess,
        aterstalld_fran: Option<String>,
        notis: Option<String>,
    ) -> PluginTillstand {
        let (stopp_tx, mut stopp_rx) = watch::channel(false);
        let tillstand = PluginTillstand {
            namn: info.namn.clone(),
            version: info.version.clone(),
            status: ProcessStatus::Kor,
            port: Some(startad.port),
            omstarter: 0,
            fel: notis,
            aterstalld_fran,
        };
        self.satt_post(
            &info.namn,
            PluginPost {
                tillstand: tillstand.clone(),
                hemlighet: Some(startad.hemlighet),
                token_hash: Some(startad.token_hash.clone()),
                stopp: Some(stopp_tx),
            },
        );

        let hanterare = self.clone();
        let data_dir_buf: PathBuf = data_dir.to_path_buf();
        tokio::spawn(async move {
            let mut child = startad.child;
            let mut stdin = Some(startad.stdin);
            let mut aktuell_token_hash = startad.token_hash;
            let mut stderr_buf = startad.stderr_buf;
            let mut omstarter: u32 = 0;

            loop {
                tokio::select! {
                    _ = stopp_rx.changed() => {
                        if *stopp_rx.borrow() {
                            // Stäng stdin först så pluginet får chansen att avsluta snyggt.
                            drop(stdin.take());
                            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            hanterare.0.tokens.write().unwrap().remove(&aktuell_token_hash);
                            break;
                        }
                    }
                    status = child.wait() => {
                        drop(stdin.take());
                        hanterare.0.tokens.write().unwrap().remove(&aktuell_token_hash);
                        if *stopp_rx.borrow() {
                            break;
                        }
                        let exit_beskrivning = match status {
                            Ok(s) => format!("avslutades ({s})"),
                            Err(e) => format!("fel vid väntan på process ({e})"),
                        };
                        let extra = hamta_stderr(&stderr_buf);
                        tracing::warn!(
                            "Pluginet '{}' {} (omstarter hittills: {}){}",
                            info.namn, exit_beskrivning, omstarter, extra
                        );

                        // Försök starta om högst MAX_OMSTARTER gånger.
                        let mut aterstartad = false;
                        while omstarter < MAX_OMSTARTER {
                            omstarter += 1;
                            // Vänta kort före omstart, avbrytbart vid stopp.
                            tokio::select! {
                                _ = stopp_rx.changed() => {
                                    if *stopp_rx.borrow() {
                                        return;
                                    }
                                }
                                _ = tokio::time::sleep(hanterare.0.omstart_vanta) => {}
                            }
                            if *stopp_rx.borrow() {
                                return;
                            }
                            match hanterare.starta_en_gang(&data_dir_buf, &info).await {
                                Ok(ny) => {
                                    child = ny.child;
                                    stdin = Some(ny.stdin);
                                    aktuell_token_hash = ny.token_hash.clone();
                                    stderr_buf = ny.stderr_buf;
                                    let mut alla = hanterare.0.processer.lock().unwrap();
                                    if let Some(post) = alla.get_mut(&info.namn) {
                                        post.tillstand.status = ProcessStatus::Kor;
                                        post.tillstand.port = Some(ny.port);
                                        post.tillstand.omstarter = omstarter;
                                        post.tillstand.fel = None;
                                        post.hemlighet = Some(ny.hemlighet);
                                        post.token_hash = Some(ny.token_hash);
                                    }
                                    aterstartad = true;
                                    break;
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        "Omstart {omstarter}/{MAX_OMSTARTER} av pluginet '{}' misslyckades: {e}",
                                        info.namn
                                    );
                                }
                            }
                        }

                        if !aterstartad {
                            let msg = format!(
                                "Pluginet '{}' kraschade och gav upp efter {MAX_OMSTARTER} omstarter{extra}",
                                info.namn
                            );
                            tracing::error!("{msg}");
                            hanterare.markera_fel(&info.namn, &info.version, omstarter, msg);
                            break;
                        }
                    }
                }
            }
        });

        tillstand
    }
}

struct StartadProcess {
    child: Child,
    stdin: ChildStdin,
    port: u16,
    hemlighet: String,
    token_hash: String,
    stderr_buf: Arc<Mutex<VecDeque<String>>>,
}

fn slumpad_hemlig(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("{prefix}{}", hex::encode(bytes))
}

fn tolka_port(rad: &str) -> Result<u16, Fel> {
    let ren = rad.trim();
    let port = if ren.starts_with('{') {
        #[derive(Deserialize)]
        struct PortObj {
            port: u16,
        }
        serde_json::from_str::<PortObj>(ren)
            .map(|o| o.port)
            .map_err(|_| Fel::regel(format!("Pluginet skrev ogiltig portrad: {ren}")))?
    } else {
        ren.parse::<u16>()
            .map_err(|_| Fel::regel(format!("Pluginet skrev ogiltig port på standard ut: {ren}")))?
    };
    if port == 0 {
        return Err(Fel::regel("Pluginet angav port 0, vilket är ogiltigt"));
    }
    Ok(port)
}

fn hamta_stderr(buf: &Arc<Mutex<VecDeque<String>>>) -> String {
    let q = buf.lock().unwrap();
    if q.is_empty() {
        return String::new();
    }
    let samlat: Vec<&str> = q.iter().map(String::as_str).collect();
    format!(": {}", samlat.join(" | "))
}

#[cfg(target_os = "linux")]
mod linux_pdeathsig {
    extern "C" {
        pub fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
        pub fn getppid() -> i32;
        pub fn _exit(status: i32) -> !;
    }
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::io;
    use std::ptr;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInfo {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInfo {
        basic: BasicLimitInfo,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: u32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    pub struct JobObjekt(Handle);

    // SAFETY: Windows Job Object-handtag kan delas mellan trådar för AssignProcessToJobObject.
    unsafe impl Send for JobObjekt {}
    unsafe impl Sync for JobObjekt {}

    impl JobObjekt {
        pub fn skapa() -> io::Result<Self> {
            unsafe {
                let h = CreateJobObjectW(ptr::null_mut(), ptr::null());
                if h.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let mut info = ExtendedLimitInfo::default();
                info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    h,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<ExtendedLimitInfo>() as u32,
                );
                if ok == 0 {
                    let err = io::Error::last_os_error();
                    CloseHandle(h);
                    return Err(err);
                }
                Ok(Self(h))
            }
        }

        pub fn lagg_till(&self, process_handle: *mut c_void) -> io::Result<()> {
            unsafe {
                if AssignProcessToJobObject(self.0, process_handle) == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            }
        }
    }

    impl Drop for JobObjekt {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}
