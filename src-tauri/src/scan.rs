//! Finds installed games and the save files that exist for them on this PC.

use crate::config::Config;
use crate::manifest::Manifest;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A game with save files found on disk.
#[derive(Debug, Clone)]
pub struct DetectedGame {
    pub name: String,
    pub source: &'static str, // "manifest" | "custom"
    pub steam_id: Option<u64>,
    /// Launchers whose cloud also syncs these saves (e.g. "steam", "gog").
    pub cloud: Vec<String>,
    /// Top-level save locations that matched (folders or files), for display.
    pub save_paths: BTreeSet<PathBuf>,
    /// Every individual file to back up.
    pub files: BTreeSet<PathBuf>,
}

impl DetectedGame {
    pub fn stats(&self) -> (u64, Option<SystemTime>) {
        let mut size = 0;
        let mut newest: Option<SystemTime> = None;
        for f in &self.files {
            if let Ok(md) = std::fs::metadata(f) {
                size += md.len();
                if let Ok(m) = md.modified() {
                    newest = Some(newest.map_or(m, |n| n.max(m)));
                }
            }
        }
        (size, newest)
    }
}

/// Facts about this PC that manifest placeholders are resolved against.
pub struct Env {
    vars: Vec<(&'static str, String)>,
    steam_root: Option<PathBuf>,
    /// Steam app id -> install folder
    steam_apps: HashMap<u64, PathBuf>,
    /// lowercased install folder name -> install folder(s), from every store
    install_dirs: HashMap<String, Vec<PathBuf>>,
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

impl Env {
    pub fn discover(config: &Config) -> Env {
        let home = dirs::home_dir().unwrap_or_default();
        let env_path = |k: &str, fallback: PathBuf| {
            std::env::var_os(k).map(PathBuf::from).unwrap_or(fallback)
        };
        let vars = vec![
            ("<home>", slash(&home)),
            ("<winAppData>", slash(&env_path("APPDATA", home.join("AppData/Roaming")))),
            ("<winLocalAppData>", slash(&env_path("LOCALAPPDATA", home.join("AppData/Local")))),
            ("<winDocuments>", slash(&dirs::document_dir().unwrap_or(home.join("Documents")))),
            ("<winPublic>", slash(&env_path("PUBLIC", PathBuf::from("C:/Users/Public")))),
            ("<winProgramData>", slash(&env_path("PROGRAMDATA", PathBuf::from("C:/ProgramData")))),
            ("<winDir>", slash(&env_path("WINDIR", PathBuf::from("C:/Windows")))),
            ("<osUserName>", std::env::var("USERNAME").unwrap_or_default()),
        ];

        let mut env = Env {
            vars,
            steam_root: None,
            steam_apps: HashMap::new(),
            install_dirs: HashMap::new(),
        };
        env.discover_steam();
        env.discover_epic();
        env.discover_gog();
        for root in &config.extra_game_roots {
            env.add_subfolders(Path::new(root));
        }
        env
    }

    fn add_install(&mut self, path: PathBuf) {
        if let Some(name) = path.file_name() {
            let key = name.to_string_lossy().to_lowercase();
            let list = self.install_dirs.entry(key).or_default();
            if !list.contains(&path) {
                list.push(path);
            }
        }
    }

    fn add_subfolders(&mut self, root: &Path) {
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    self.add_install(e.path());
                }
            }
        }
    }

    fn discover_steam(&mut self) {
        let root = steam_root_from_registry()
            .or_else(|| Some(PathBuf::from(r"C:\Program Files (x86)\Steam")))
            .filter(|p| p.is_dir());
        let Some(root) = root else { return };

        let mut libraries = vec![root.clone()];
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = std::fs::read_to_string(vdf) {
            for line in text.lines() {
                let parts = quoted_strings(line);
                if parts.len() == 2 && parts[0].eq_ignore_ascii_case("path") {
                    let lib = PathBuf::from(parts[1].replace("\\\\", "\\"));
                    if !libraries.contains(&lib) {
                        libraries.push(lib);
                    }
                }
            }
        }

        for lib in &libraries {
            let steamapps = lib.join("steamapps");
            self.add_subfolders(&steamapps.join("common"));
            let Ok(rd) = std::fs::read_dir(&steamapps) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
                let (mut appid, mut installdir) = (None, None);
                for line in text.lines() {
                    let p = quoted_strings(line);
                    if p.len() == 2 {
                        match p[0].to_ascii_lowercase().as_str() {
                            "appid" => appid = p[1].parse::<u64>().ok(),
                            "installdir" => installdir = Some(p[1].clone()),
                            _ => {}
                        }
                    }
                }
                if let (Some(id), Some(dir)) = (appid, installdir) {
                    let base = steamapps.join("common").join(dir);
                    self.steam_apps.insert(id, base.clone());
                    self.add_install(base);
                }
            }
        }
        self.steam_root = Some(root);
    }

    fn discover_epic(&mut self) {
        let dir = PathBuf::from(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests");
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "item") {
                let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                if let Some(loc) = v.get("InstallLocation").and_then(|l| l.as_str()) {
                    self.add_install(PathBuf::from(loc));
                }
            }
        }
    }

    #[cfg(windows)]
    fn discover_gog(&mut self) {
        use winreg::RegKey;
        use winreg::enums::HKEY_LOCAL_MACHINE;
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        for key in [r"SOFTWARE\WOW6432Node\GOG.com\Games", r"SOFTWARE\GOG.com\Games"] {
            let Ok(games) = hklm.open_subkey(key) else { continue };
            for id in games.enum_keys().flatten() {
                if let Ok(g) = games.open_subkey(&id)
                    && let Ok(path) = g.get_value::<String, _>("path")
                {
                    self.add_install(PathBuf::from(path));
                }
            }
        }
    }

    #[cfg(not(windows))]
    fn discover_gog(&mut self) {}

    /// Install folders this game might be in.
    fn bases_for(&self, name_dirs: impl Iterator<Item = String>, steam_id: Option<u64>) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        if let Some(p) = steam_id.and_then(|id| self.steam_apps.get(&id)) {
            out.push(p.clone());
        }
        for d in name_dirs {
            if let Some(list) = self.install_dirs.get(&d.to_lowercase()) {
                for p in list {
                    if !out.contains(p) {
                        out.push(p.clone());
                    }
                }
            }
        }
        out
    }

    /// Expands one manifest path into concrete glob patterns.
    fn expand(&self, raw: &str, bases: &[PathBuf], steam_installed: bool) -> Vec<String> {
        // Linux/macOS-only or registry placeholders: not handled on Windows.
        if raw.contains("<xdg") || raw.contains("<reg") || raw.contains("<game>") {
            return vec![];
        }
        let mut pattern = raw.to_string();
        for (k, v) in &self.vars {
            pattern = pattern.replace(k, &glob::Pattern::escape(v));
        }
        pattern = pattern.replace("<storeUserId>", "*");

        let mut stage: Vec<String> = vec![pattern];

        if stage[0].contains("<root>") {
            let mut roots: Vec<PathBuf> = Vec::new();
            if steam_installed && let Some(r) = &self.steam_root {
                roots.push(r.clone());
            }
            for b in bases {
                // Steam: <root>/steamapps/common/<game>
                if let Some(r) = b.parent().and_then(Path::parent).and_then(Path::parent)
                    && r.join("steamapps").is_dir()
                    && !roots.contains(&r.to_path_buf())
                {
                    roots.push(r.to_path_buf());
                }
            }
            stage = roots
                .iter()
                .map(|r| stage[0].replace("<root>", &glob::Pattern::escape(&slash(r))))
                .collect();
        }

        if stage.iter().any(|p| p.contains("<base>")) {
            stage = stage
                .iter()
                .flat_map(|p| {
                    bases
                        .iter()
                        .map(move |b| p.replace("<base>", &glob::Pattern::escape(&slash(b))))
                })
                .collect();
        }

        // Never back up an entire install folder: only things inside it.
        stage.retain(|p| {
            !p.contains('<')
                && !bases.iter().any(|b| {
                    p.trim_end_matches(['/', '*']).eq_ignore_ascii_case(&slash(b))
                })
        });
        stage
    }
}

#[cfg(windows)]
fn steam_root_from_registry() -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam").ok()?;
    let path: String = key.get_value("SteamPath").ok()?;
    Some(PathBuf::from(path))
}

#[cfg(not(windows))]
fn steam_root_from_registry() -> Option<PathBuf> {
    None
}

/// Pulls the "quoted" strings out of a Valve KeyValues (VDF/ACF) line.
fn quoted_strings(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inside = false;
    let mut escaped = false;
    for c in line.chars() {
        if inside {
            if escaped {
                cur.push('\\');
                cur.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                out.push(std::mem::take(&mut cur));
                inside = false;
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            inside = true;
        }
    }
    out
}

/// The part of a glob pattern before the first wildcard component.
fn literal_prefix(pattern: &str) -> PathBuf {
    let mut out = String::new();
    for comp in pattern.split('/') {
        if comp.contains(['*', '?', '[']) {
            break;
        }
        out.push_str(comp);
        out.push('/');
    }
    PathBuf::from(out.trim_end_matches('/').replace("[[]", "["))
}

/// Adds the files matched by a glob pattern (folders are walked recursively).
fn collect(pattern: &str, game: &mut DetectedGame, ex: &Excluder) {
    let prefix = literal_prefix(pattern);
    if prefix.as_os_str().is_empty() || !prefix.exists() {
        return;
    }
    let opts = glob::MatchOptions {
        case_sensitive: false,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    let Ok(paths) = glob::glob_with(pattern, opts) else { return };
    for p in paths.flatten() {
        add_path(&p, game, ex);
    }
}

/// Files that are never backed up (logs, caches, crash dumps…).
pub struct Excluder {
    patterns: Vec<glob::Pattern>,
}

impl Excluder {
    pub fn new(patterns: &[String]) -> Excluder {
        Excluder {
            patterns: patterns
                .iter()
                .filter_map(|p| glob::Pattern::new(p.trim()).ok())
                .collect(),
        }
    }

    pub fn is_excluded(&self, path: &Path) -> bool {
        let s = slash(path);
        let opts = glob::MatchOptions {
            case_sensitive: false,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        };
        self.patterns.iter().any(|p| p.matches_with(&s, opts))
    }
}

/// Glob results mix `/` and `\`; use Windows separators consistently.
fn normalize(p: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(p.to_string_lossy().replace('/', "\\"))
    } else {
        p.to_path_buf()
    }
}

fn add_path(p: &Path, game: &mut DetectedGame, ex: &Excluder) {
    let p = &normalize(p);
    if p.is_file() {
        if !ex.is_excluded(p) {
            game.files.insert(p.to_path_buf());
            game.save_paths.insert(p.to_path_buf());
        }
    } else if p.is_dir() {
        let before = game.files.len();
        for e in walkdir::WalkDir::new(p).into_iter().flatten() {
            if e.file_type().is_file() && !ex.is_excluded(e.path()) {
                game.files.insert(e.into_path());
            }
        }
        if game.files.len() > before {
            game.save_paths.insert(p.to_path_buf());
        }
    }
}

/// Scans every manifest game plus the user's custom games.
pub fn scan(manifest: &Manifest, config: &Config) -> BTreeMap<String, DetectedGame> {
    let env = Env::discover(config);
    let ex = Excluder::new(&config.exclude_patterns);
    let mut found = BTreeMap::new();

    for (name, entry) in manifest {
        if entry.files.is_empty() {
            continue;
        }
        let steam_id = entry.steam.as_ref().and_then(|s| s.id);
        let steam_installed = steam_id.is_some_and(|id| env.steam_apps.contains_key(&id));
        let bases = env.bases_for(entry.install_dir.keys().cloned(), steam_id);

        let mut game = DetectedGame {
            name: name.clone(),
            source: "manifest",
            steam_id,
            cloud: entry.cloud_launchers(),
            save_paths: BTreeSet::new(),
            files: BTreeSet::new(),
        };
        for (raw, fe) in &entry.files {
            if !fe.as_ref().is_none_or(|f| f.applies_to_windows()) {
                continue;
            }
            for pattern in env.expand(raw, &bases, steam_installed) {
                collect(&pattern, &mut game, &ex);
            }
        }
        if !game.files.is_empty() {
            found.insert(name.clone(), game);
        }
    }

    for cg in &config.custom_games {
        let game = found.entry(cg.name.clone()).or_insert_with(|| DetectedGame {
            name: cg.name.clone(),
            source: "custom",
            steam_id: None,
            cloud: vec![],
            save_paths: BTreeSet::new(),
            files: BTreeSet::new(),
        });
        for p in &cg.paths {
            add_path(Path::new(p), game, &ex);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vdf_parsing() {
        assert_eq!(
            quoted_strings("\t\t\"path\"\t\t\"D:\\\\SteamLibrary\""),
            vec!["path".to_string(), "D:\\\\SteamLibrary".to_string()]
        );
    }

    #[test]
    fn excludes_junk() {
        let ex = Excluder::new(&crate::config::default_excludes());
        let yes = [
            r"C:\Users\me\AppData\Roaming\ParadoxInteractive\Magicka2\logs\console_2026.txt",
            r"H:\Documentos\Elder Scrolls Online\live\ShaderCache.cooked",
            r"C:\Users\me\AppData\LocalLow\Team17\Overcooked2\output_log.txt",
            r"C:\Users\me\AppData\LocalLow\Co\Game\Player.LOG",
            r"C:\Users\me\AppData\Local\X\Analytics\ArchivedEvents\1\s",
        ];
        let no = [
            r"C:\Users\me\AppData\LocalLow\Black Mermaid\Moonscars\Slot1_Rel.json",
            r"H:\Documentos\My Games\Terraria\Players\hero.plr",
            r"C:\Users\me\AppData\Local\Pal\Saved\SaveGames\0\Level.sav",
        ];
        for p in yes {
            assert!(ex.is_excluded(Path::new(p)), "should exclude {p}");
        }
        for p in no {
            assert!(!ex.is_excluded(Path::new(p)), "should keep {p}");
        }
    }

    #[test]
    fn prefix() {
        assert_eq!(literal_prefix("C:/a/b/*/c"), PathBuf::from("C:/a/b"));
        assert_eq!(literal_prefix("C:/a/b"), PathBuf::from("C:/a/b"));
    }

    /// Backs up one game into a scratch folder to debug a failing backup.
    /// SFM_MANIFEST=<path> SFM_GAME=<name> SFM_OUT=<dir> cargo test backup_one -- --ignored --nocapture
    #[test]
    #[ignore]
    fn backup_one() {
        let m = crate::manifest::load(Path::new(&std::env::var("SFM_MANIFEST").unwrap())).unwrap();
        let name = std::env::var("SFM_GAME").unwrap();
        let out = PathBuf::from(std::env::var("SFM_OUT").unwrap());
        let games = scan(&m, &Config::default());
        let g = &games[&name];
        println!("save paths: {:#?}", g.save_paths);
        println!("files: {:#?}", g.files);
        let files: Vec<PathBuf> = g.files.iter().cloned().collect();
        let roots: Vec<PathBuf> = g.save_paths.iter().cloned().collect();
        match crate::backup::create(&out, &name, &files, &roots, "manual") {
            Ok(meta) => println!("OK: {} files", meta.files.len()),
            Err(e) => println!("FAILED: {e:#}"),
        }
    }

    /// Run with: SFM_MANIFEST=<path> cargo test scan_real -- --ignored --nocapture
    #[test]
    #[ignore]
    fn scan_real() {
        let path = std::env::var("SFM_MANIFEST").unwrap();
        let m = crate::manifest::load(Path::new(&path)).unwrap();
        let t = std::time::Instant::now();
        let games = scan(&m, &Config::default());
        println!("scan took {:?}, found {}", t.elapsed(), games.len());
        let backup_root = Config::default().backup_root;
        let (mut total, mut longest) = (0u64, (0usize, String::new()));
        for g in games.values() {
            let (size, _) = g.stats();
            total += size;
            let files: Vec<PathBuf> = g.files.iter().cloned().collect();
            let roots: Vec<PathBuf> = g.save_paths.iter().cloned().collect();
            for (_, stored) in crate::backup::assign_storage(&files, &roots) {
                // <root>\<game>\<YYYY-MM-DD_HH-MM-SS>\<stored>
                let full = format!(
                    "{}\\{}\\2026-01-01_00-00-00\\{}",
                    backup_root,
                    crate::backup::safe_name(&g.name),
                    stored
                );
                if full.len() > longest.0 {
                    longest = (full.len(), full);
                }
            }
            println!("{} | {} files | {} bytes", g.name, g.files.len(), size);
        }
        println!("TOTAL {} bytes", total);
        println!("LONGEST {} chars: {}", longest.0, longest.1);
    }
}
