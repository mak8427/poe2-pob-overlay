use crate::config::cache_dir;
use crate::types::{
    GuideItemMatch, GuidePassiveNode, GuideProgress, GuideSkillCheck, GuideSkillGroupCheck,
    ItemMeta,
};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const GUIDE_CACHE_TTL_SECS: u64 = 24 * 3600;
const OVERLAY_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2)"
);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedGuideSkillGroup {
    pub active_id: String,
    pub support_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedGuideStage {
    pub name: String,
    pub min_level: i64,
    pub max_level: i64,
    pub passive_order: Vec<i64>,
    pub skill_groups: Vec<ParsedGuideSkillGroup>,
    /// Normalized slot name ("Helmet", "Body Armour", "Weapon 1", "Weapon 2", "Ring", "Amulet", "Belt", "Gloves", "Boots")
    /// -> prioritized list of human-readable affix goals
    pub slot_affixes: HashMap<String, Vec<String>>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedGuide {
    pub title: String,
    pub provider: String,
    pub source_url: String,
    pub stages: Vec<ParsedGuideStage>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedNodeMeta {
    pub id: i64,
    pub name: String,
    pub node_type: String,
    pub stats: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedGemMeta {
    pub name: String,
    #[allow(dead_code)]
    pub is_support: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BuildSnapshotLite {
    #[allow(dead_code)]
    pub level: i64,
    pub allocated_node_ids: HashSet<i64>,
    pub equipped_gem_names_lower: HashSet<String>,
    pub equipped_gem_ids_lower: HashSet<String>,
}

fn curl_escape_cfg(s: &str) -> String {
    s.replace(['\r', '\n', '\0'], "")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

pub fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<(u16, String)> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-L",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--max-time",
        "12",
        "--max-filesize",
        "20971520",
        "-A",
        OVERLAY_UA,
        "-w",
        "\n%{http_code}",
    ]);

    let use_stdin_cfg = !headers.is_empty();
    if use_stdin_cfg {
        cmd.args(["-K", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    cmd.arg("--").arg(url);

    let out = if use_stdin_cfg {
        let mut child = cmd.spawn().context("failed to run curl")?;
        if let Some(mut stdin) = child.stdin.take() {
            let mut cfg = String::new();
            for (k, v) in headers {
                cfg.push_str(&format!(
                    "header = \"{}: {}\"\n",
                    curl_escape_cfg(k),
                    curl_escape_cfg(v)
                ));
            }
            let _ = stdin.write_all(cfg.as_bytes());
        }
        child.wait_with_output().context("failed to run curl")?
    } else {
        cmd.output().context("failed to run curl")?
    };

    if !out.status.success() {
        return Err(anyhow!(
            "curl failed for {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (body, code_str) = text
        .rsplit_once('\n')
        .ok_or_else(|| anyhow!("unexpected curl output"))?;
    let code: u16 = code_str.trim().parse().unwrap_or(0);
    Ok((code, body.to_string()))
}

fn cache_key(source: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in source.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}.json")
}

fn guide_has_content(guide: &ParsedGuide) -> bool {
    guide.stages.iter().any(|s| {
        !s.passive_order.is_empty() || !s.skill_groups.is_empty() || !s.slot_affixes.is_empty()
    })
}

fn atomic_write_file(path: &Path, content: &str) -> Result<()> {
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("guide.json"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, content)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn expand_tilde(src: &str) -> PathBuf {
    if let Some(rest) = src.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return Path::new(&home).join(rest);
    }
    PathBuf::from(src)
}

pub fn load_guide<F>(source: &str, force_refresh: bool, mut decode_pob: F) -> Result<ParsedGuide>
where
    F: FnMut(&str) -> Result<String>,
{
    let src = source.trim();
    if src.is_empty() {
        return Err(anyhow!("empty guide source"));
    }

    // Check local files first (no HTTP caching needed; expands leading ~/)
    let local_path = expand_tilde(src);
    if local_path.exists() {
        let ext = local_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let raw = fs::read_to_string(&local_path)?;
        return if ext == "build" || raw.trim_start().starts_with('{') {
            parse_poe2_build_file(&raw, src)
        } else {
            parse_pob_xml_guide(&raw, src, "PoB XML")
        };
    }

    // Check disk cache for remote URLs (24h TTL, fallback to stale on offline error)
    let cdir = cache_dir().join("guides");
    let cfile = cdir.join(cache_key(src));
    let mut stale_fallback: Option<ParsedGuide> = None;
    if !force_refresh && cfile.exists() {
        let fresh = fs::metadata(&cfile)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mt| SystemTime::now().duration_since(mt).ok())
            .is_some_and(|age| age < Duration::from_secs(GUIDE_CACHE_TTL_SECS));
        if let Ok(raw) = fs::read_to_string(&cfile)
            && let Ok(parsed) = serde_json::from_str::<ParsedGuide>(&raw)
                && guide_has_content(&parsed) {
                    if fresh {
                        return Ok(parsed);
                    }
                    stale_fallback = Some(parsed);
                }
    }

    let fetch_res: Result<ParsedGuide> = if src.contains("maxroll.gg/poe2/planner/")
        || src.contains("maxroll.gg/poe2/build-guides/")
    {
        fetch_maxroll_guide(src)
    } else if let Some((provider, raw_url)) = resolve_pob_site_raw_url(src) {
        http_get(&raw_url, &[]).and_then(|(code, body)| {
            if code != 200 || body.trim().is_empty() {
                return Err(anyhow!("Failed to fetch {provider} build (HTTP {code})"));
            }
            let xml = decode_pob(body.trim())?;
            parse_pob_xml_guide(&xml, src, &provider)
        })
    } else if src.contains("mobalytics.gg") {
        http_get(src, &[]).and_then(|(code, body)| {
            if code == 200 {
                try_parse_mobalytics_html(&body, src).ok_or_else(|| {
                    anyhow!(
                        "Mobalytics page could not be parsed directly. Click 'Download Build File' (.build) or Export PoB on Mobalytics and set guide_source to that file/code."
                    )
                })
            } else {
                Err(anyhow!(
                    "Mobalytics returned HTTP {code} (protected page). On Mobalytics, click 'Download Build File' (.build) or export a PoB code and point guide_source to it."
                ))
            }
        })
    } else if !src.starts_with("http://")
        && !src.starts_with("https://")
        && !src.starts_with("~/")
        && !src.starts_with('/')
        && src.len() > 60
    {
        // Treat as raw PoB share code
        decode_pob(src).and_then(|xml| parse_pob_xml_guide(&xml, "pob-code", "PoB Code"))
    } else if src.starts_with("~/") || src.starts_with('/') {
        Err(anyhow!("Guide file not found: {}", local_path.display()))
    } else {
        Err(anyhow!("Unsupported guide source URL: {src}"))
    };

    let parsed = match fetch_res {
        Ok(p) => p,
        Err(e) => {
            if let Some(stale) = stale_fallback {
                eprintln!("Warning: guide refresh failed ({e}); using cached guide");
                return Ok(stale);
            }
            return Err(e);
        }
    };

    if guide_has_content(&parsed) {
        let _ = fs::create_dir_all(&cdir);
        if let Ok(s) = serde_json::to_string(&parsed) {
            let _ = atomic_write_file(&cfile, &s);
        }
    }
    Ok(parsed)
}

fn normalize_url_base(url: &str) -> String {
    let no_frag = url.trim().split('#').next().unwrap_or("");
    let no_query = no_frag.split('?').next().unwrap_or("");
    let trimmed = no_query.trim_end_matches('/');
    let https = if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        trimmed.to_string()
    };
    if let Some(rest) = https.strip_prefix("https://www.") {
        format!("https://{rest}")
    } else {
        https
    }
}

fn resolve_pob_site_raw_url(url: &str) -> Option<(String, String)> {
    let norm = normalize_url_base(url);
    if let Some(rest) = norm.strip_prefix("https://pobb.in/") {
        let rest = rest.strip_prefix("pob/").unwrap_or(rest);
        let id = rest.split('/').next().filter(|s| !s.is_empty())?;
        return Some(("pobb.in".into(), format!("https://pobb.in/pob/{id}")));
    }
    if let Some(rest) = norm.strip_prefix("https://maxroll.gg/poe2/pob/") {
        let id = rest.split('/').next().filter(|s| !s.is_empty())?;
        return Some((
            "Maxroll PoB".into(),
            format!("https://maxroll.gg/poe2/api/pob/{id}"),
        ));
    }
    if (norm.contains("poe.ninja") || norm.contains("poe2.ninja"))
        && let Some((_, tail)) = norm.split_once("/pob/") {
            let tail = tail.strip_prefix("raw/").unwrap_or(tail);
            let id = tail.split('/').next().filter(|s| !s.is_empty())?;
            return Some((
                "poe.ninja".into(),
                format!("https://poe.ninja/poe2/pob/raw/{id}"),
            ));
        }
    if let Some(rest) = norm.strip_prefix("https://poe2db.tw/pob/") {
        let id = rest.split('/').next().filter(|s| !s.is_empty())?;
        return Some((
            "poe2db.tw".into(),
            format!("https://poe2db.tw/pob/{id}/raw"),
        ));
    }
    if let Some(rest) = norm.strip_prefix("https://pob.codes/b/") {
        let id = rest.split('/').next().filter(|s| !s.is_empty())?;
        return Some(("pob.codes".into(), format!("https://api.pob.codes/{id}/raw")));
    }
    if let Some(rest) = norm.strip_prefix("https://pastebin.com/") {
        let rest = rest.strip_prefix("raw/").unwrap_or(rest);
        let id = rest.split('/').next().filter(|s| !s.is_empty())?;
        return Some((
            "Pastebin".into(),
            format!("https://pastebin.com/raw/{id}"),
        ));
    }
    None
}

fn is_generic_planner_slug(id: &str) -> bool {
    matches!(
        id.to_lowercase().as_str(),
        "create" | "build" | "builds" | "new" | "guides" | "poe2" | "planner" | "import"
    )
}

fn extract_maxroll_planner_id_from_html(html: &str) -> Option<String> {
    for needle in ["maxroll.gg/poe2/planner/", "/poe2/planner/"] {
        let mut cursor = html;
        while let Some((_, rest)) = cursor.split_once(needle) {
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if id.len() >= 5 && !is_generic_planner_slug(&id) {
                return Some(id);
            }
            cursor = rest;
        }
    }
    None
}

fn extract_maxroll_planner_id(url: &str) -> Result<String> {
    if let Some((_, tail)) = url.split_once("/planner/") {
        let id = tail
            .split(['/', '#', '?'])
            .next()
            .unwrap_or("")
            .trim();
        if !id.is_empty() && !is_generic_planner_slug(id) {
            return Ok(id.to_string());
        }
    }
    let (code, html) = http_get(url, &[])?;
    if code != 200 {
        return Err(anyhow!("Failed to load Maxroll guide page (HTTP {code})"));
    }
    extract_maxroll_planner_id_from_html(&html)
        .ok_or_else(|| anyhow!("Could not find embedded Maxroll planner ID on {url}"))
}

fn infer_stage_level_range(name: &str, idx: usize, total: usize) -> (i64, i64) {
    let low = name.to_lowercase();
    // Parse explicit ranges like "1-22" or "22-65"
    let mut nums = Vec::new();
    let mut cur = String::new();
    for ch in low.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse::<i64>() {
                nums.push(v);
            }
            cur.clear();
        }
    }
    if !cur.is_empty()
        && let Ok(v) = cur.parse::<i64>() {
            nums.push(v);
        }
    if nums.len() >= 2 && nums[0] < nums[1] && nums[1] <= 100 {
        return (nums[0], nums[1]);
    }
    if low.contains("endgame") || low.contains("t15") || low.contains("pinnacle") {
        return (65, 100);
    }
    if low.contains("campaign")
        || low.contains("swap")
        || low.contains("act")
        || low.contains("cruel")
    {
        return (22, 64);
    }
    if idx == 0 && total > 1 {
        return (1, 21);
    }
    if total > 1 && idx + 1 == total {
        return (65, 100);
    }
    (1, 100)
}

fn normalize_maxroll_slot(slot: &str) -> String {
    match slot {
        "Helm" | "Helmet" => "Helmet",
        "BodyArmour" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" => "Weapon 1",
        "Offhand" | "Weapon2" | "Weapon 2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring 1" | "Ring 2" => "Ring",
        "Amulet" => "Amulet",
        "Belt" => "Belt",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        other => other,
    }
    .to_string()
}

pub fn normalize_pob_slot(slot: &str) -> String {
    match slot {
        "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Weapon 1 Swap" | "Weapon 1 Set 3" => "Weapon 1",
        "Weapon 2 Swap" | "Weapon 2 Set 3" => "Weapon 2",
        other => other,
    }
    .to_string()
}

fn humanize_maxroll_stat_key(key: &str) -> Option<&'static str> {
    let k = key.to_lowercase();
    if k.contains("maximum_life") || k == "base_life" {
        Some("Maximum Life")
    } else if k.contains("physical_damage_reduction_rating")
        || (k.contains("armour") && !k.contains("elemental"))
    {
        Some("Armour")
    } else if k.contains("armour") && k.contains("elemental") {
        Some("Armour applies to Ele")
    } else if k.contains("block") {
        Some("Block Chance")
    } else if k.contains("movement_velocity") || k.contains("movement_speed") {
        Some("Movement Speed")
    } else if k.contains("fire_damage_resistance") {
        Some("Fire Resistance")
    } else if k.contains("cold_damage_resistance") {
        Some("Cold Resistance")
    } else if k.contains("lightning_damage_resistance") {
        Some("Lightning Resistance")
    } else if k.contains("chaos_damage_resistance") {
        Some("Chaos Resistance")
    } else if k.contains("all_elemental_resistances") || k.contains("resist_all_elements") {
        Some("Elemental Resistances")
    } else if k.contains("spirit") {
        Some("Spirit")
    } else if k.contains("energy_shield") {
        Some("Energy Shield")
    } else if k.contains("evasion") {
        Some("Evasion")
    } else if k.contains("attack_speed") {
        Some("Attack Speed")
    } else if k.contains("cast_speed") {
        Some("Cast Speed")
    } else if k.contains("critical_strike_chance") {
        Some("Critical Chance")
    } else if k.contains("critical_strike_multiplier") || k.contains("critical_damage") {
        Some("Critical Damage")
    } else if k.contains("accuracy") {
        Some("Accuracy")
    } else if k.contains("physical_damage") {
        Some("Physical Damage")
    } else if k.contains("fire_damage")
        || k.contains("cold_damage")
        || k.contains("lightning_damage")
        || k.contains("elemental_damage")
    {
        Some("Elemental Damage")
    } else if k.contains("skill_level") || k.contains("gem_level") || k.contains("melee_skill") {
        Some("+Skill Levels")
    } else if k.contains("strength") {
        Some("Strength")
    } else if k.contains("dexterity") {
        Some("Dexterity")
    } else if k.contains("intelligence") {
        Some("Intelligence")
    } else if k.contains("all_attributes") {
        Some("All Attributes")
    } else if k.contains("light_radius") {
        Some("Light Radius")
    } else if k.contains("life_regeneration") || k.contains("life_regen") {
        Some("Life Regen")
    } else if k.contains("life_leech") {
        Some("Life Leech")
    } else if k.contains("mana_regeneration") {
        Some("Mana Regen")
    } else if k.contains("item_found_rarity") || k.contains("rarity") {
        Some("Item Rarity")
    } else if k.contains("area_of_effect") {
        Some("Area of Effect")
    } else if k.contains("thorns") {
        Some("Thorns")
    } else if k.contains("stun") {
        Some("Stun")
    } else {
        None
    }
}

fn humanize_pob_mod_line(line: &str) -> Option<&'static str> {
    let l = line.trim();
    if l.is_empty() || l.starts_with('-') || l.starts_with('{') {
        return None;
    }
    let m = l.to_lowercase();
    if m.starts_with("rarity:")
        || m.starts_with("item class:")
        || m.starts_with("item level:")
        || m.starts_with("levelreq:")
        || m.starts_with("implicits:")
        || m.starts_with("sockets:")
        || m.starts_with("quality:")
        || m.starts_with("requires ")
        || m.starts_with("unique id:")
        || m.starts_with("crafted:")
    {
        return None;
    }
    if m.contains("maximum life") {
        Some("Maximum Life")
    } else if m.contains("armour") && m.contains("elemental") {
        Some("Armour applies to Ele")
    } else if m.contains("armour") {
        Some("Armour")
    } else if m.contains("block") {
        Some("Block Chance")
    } else if m.contains("movement speed") {
        Some("Movement Speed")
    } else if m.contains("all elemental resistances") {
        Some("Elemental Resistances")
    } else if m.contains("fire resistance") {
        Some("Fire Resistance")
    } else if m.contains("cold resistance") {
        Some("Cold Resistance")
    } else if m.contains("lightning resistance") {
        Some("Lightning Resistance")
    } else if m.contains("chaos resistance") {
        Some("Chaos Resistance")
    } else if m.contains("spirit") {
        Some("Spirit")
    } else if m.contains("energy shield") {
        Some("Energy Shield")
    } else if m.contains("evasion") {
        Some("Evasion")
    } else if m.contains("attack speed") {
        Some("Attack Speed")
    } else if m.contains("cast speed") {
        Some("Cast Speed")
    } else if m.contains("critical damage") {
        Some("Critical Damage")
    } else if m.contains("critical") {
        Some("Critical Chance")
    } else if m.contains("accuracy") {
        Some("Accuracy")
    } else if m.contains("level of all") {
        Some("+Skill Levels")
    } else if m.contains("physical damage") {
        Some("Physical Damage")
    } else if m.contains("fire damage")
        || m.contains("cold damage")
        || m.contains("lightning damage")
        || m.contains("elemental damage")
    {
        Some("Elemental Damage")
    } else if m.contains("all attributes") {
        Some("All Attributes")
    } else if m.contains("strength") {
        Some("Strength")
    } else if m.contains("dexterity") {
        Some("Dexterity")
    } else if m.contains("intelligence") {
        Some("Intelligence")
    } else if m.contains("light radius") {
        Some("Light Radius")
    } else if m.contains("regenerate") && m.contains("life") {
        Some("Life Regen")
    } else if m.contains("leech") && m.contains("life") {
        Some("Life Leech")
    } else if m.contains("mana regeneration") {
        Some("Mana Regen")
    } else if m.contains("rarity of items") {
        Some("Item Rarity")
    } else if m.contains("area of effect") {
        Some("Area of Effect")
    } else if m.contains("thorns") {
        Some("Thorns")
    } else if m.contains("stun") {
        Some("Stun")
    } else {
        None
    }
}

fn fetch_maxroll_guide(url: &str) -> Result<ParsedGuide> {
    let planner_id = extract_maxroll_planner_id(url)?;
    let api_url = format!("https://planners.maxroll.gg/profiles/poe2/{planner_id}");
    let (code, body) = http_get(&api_url, &[])?;
    if code != 200 {
        return Err(anyhow!(
            "Failed to fetch Maxroll planner {planner_id} (HTTP {code})"
        ));
    }
    let outer: Value = serde_json::from_str(&body)?;
    let title = outer
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Maxroll PoE 2 Guide")
        .to_string();
    let inner_str = outer
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Maxroll planner missing data payload"))?;
    let data: Value = serde_json::from_str(inner_str)?;
    let all_items = data
        .get("items")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let profiles = data
        .get("profiles")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("Maxroll planner has no profiles"))?;

    let mut stages = Vec::new();
    let total = profiles.len();
    for (idx, p) in profiles.iter().enumerate() {
        let name = p
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Stage")
            .to_string();
        let (min_level, max_level) = infer_stage_level_range(&name, idx, total);

        // Passive history (ordered node IDs, O(1) dedupe via HashSet)
        let mut passive_order = Vec::new();
        let mut seen_passives = HashSet::new();
        if let Some(pv) = p.get("passives") {
            let active_idx = pv.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = pv.get("variants").and_then(|v| v.as_array())
                && let Some(var) = variants.get(active_idx).or_else(|| variants.first())
                    && let Some(hist) = var.get("history").and_then(|v| v.as_array()) {
                        passive_order.reserve(hist.len());
                        for n in hist {
                            if let Some(id) = n.as_i64()
                                && seen_passives.insert(id) {
                                    passive_order.push(id);
                                }
                        }
                    }
        }

        // Skill groups from active step (or first step)
        let mut skill_groups = Vec::new();
        if let Some(sk) = p.get("skills") {
            let step_idx = sk.get("step").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(steps) = sk.get("steps").and_then(|v| v.as_array())
                && let Some(st) = steps.get(step_idx).or_else(|| steps.first())
                    && let Some(slist) = st.get("skills").and_then(|v| v.as_array()) {
                        for grp in slist {
                            if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                                let mut ids: Vec<String> = gems
                                    .iter()
                                    .filter_map(|g| g.get("id").and_then(|x| x.as_str()))
                                    .map(|s| s.to_string())
                                    .collect();
                                if !ids.is_empty() {
                                    let active_id = ids.remove(0);
                                    skill_groups.push(ParsedGuideSkillGroup {
                                        active_id,
                                        support_ids: ids,
                                    });
                                }
                            }
                        }
                    }
        }

        // Slot target affixes from equipment variant -> top-level items
        let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(eq) = p.get("equipment") {
            let active_idx = eq.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = eq.get("variants").and_then(|v| v.as_array())
                && let Some(var) = variants.get(active_idx).or_else(|| variants.first())
                    && let Some(map) = var.get("items").and_then(|v| v.as_object()) {
                        for (slot_key, item_id_val) in map {
                            if slot_key.starts_with("Flask") || slot_key.starts_with("Charm") {
                                continue;
                            }
                            let item_id_str = item_id_val
                                .as_i64()
                                .map(|n| n.to_string())
                                .or_else(|| item_id_val.as_str().map(|s| s.to_string()));
                            let Some(id_str) = item_id_str else {
                                continue;
                            };
                            let Some(item_obj) = all_items.get(&id_str) else {
                                continue;
                            };
                            let norm_slot = normalize_maxroll_slot(slot_key);
                            let entry = slot_affixes.entry(norm_slot.clone()).or_default();

                            // If unique, record unique base/name hint
                            if item_obj.get("rarity").and_then(|v| v.as_str()) == Some("unique")
                                && let Some(uname) = item_obj.get("name").and_then(|v| v.as_str()) {
                                    let tag = format!("Unique: {uname}");
                                    if !entry.contains(&tag) {
                                        entry.push(tag);
                                    }
                                }
                            // Check item properties (armour / block / evasion / es)
                            if let Some(props) =
                                item_obj.get("properties").and_then(|v| v.as_object())
                            {
                                if props.get("armour").and_then(|v| v.as_f64()).unwrap_or(0.0) > 0.0
                                    && !entry.iter().any(|x| x == "Armour")
                                {
                                    entry.push("Armour".to_string());
                                }
                                if props.get("block").and_then(|v| v.as_f64()).unwrap_or(0.0) > 0.0
                                    && !entry.iter().any(|x| x == "Block Chance")
                                {
                                    entry.push("Block Chance".to_string());
                                }
                            }
                            // Extract explicit + implicit + enchant stats
                            if let Some(stats_obj) =
                                item_obj.get("stats").and_then(|v| v.as_object())
                            {
                                for bucket in ["explicit", "implicit", "fractured", "enchant"] {
                                    if let Some(bmap) =
                                        stats_obj.get(bucket).and_then(|v| v.as_object())
                                    {
                                        for stat_key in bmap.keys() {
                                            if let Some(human) = humanize_maxroll_stat_key(stat_key)
                                                && !entry.iter().any(|x| x == human) {
                                                    entry.push(human.to_string());
                                                }
                                        }
                                    }
                                }
                            }
                        }
                    }
        }

        // Ensure sensible defaults if a stage had empty equipment stats
        if slot_affixes
            .get("Weapon 2")
            .is_none_or(|v| v.is_empty())
            && name.to_lowercase().contains("shield")
        {
            slot_affixes.insert(
                "Weapon 2".to_string(),
                vec![
                    "Armour".into(),
                    "Block Chance".into(),
                    "Maximum Life".into(),
                    "Elemental Resistances".into(),
                ],
            );
        }

        stages.push(ParsedGuideStage {
            name,
            min_level,
            max_level,
            passive_order,
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        });
    }

    Ok(ParsedGuide {
        title,
        provider: "Maxroll".to_string(),
        source_url: url.to_string(),
        stages,
    })
}

fn parse_poe2_build_file(raw: &str, src: &str) -> Result<ParsedGuide> {
    let val: Value = serde_json::from_str(raw).context("invalid .build JSON")?;
    let title = val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("PoE 2 Build File")
        .to_string();

    let mut passive_order = Vec::new();
    if let Some(arr) = val.get("passives").and_then(|v| v.as_array()) {
        for p in arr {
            if let Some(id) = p.as_i64() {
                passive_order.push(id);
            } else if let Some(id) = p.get("hash").and_then(|v| v.as_i64()) {
                passive_order.push(id);
            }
        }
    }

    let mut skill_groups = Vec::new();
    if let Some(arr) = val.get("skills").and_then(|v| v.as_array()) {
        for grp in arr {
            let active = grp
                .get("id")
                .or_else(|| grp.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let supports: Vec<String> = grp
                .get("supports")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str()
                                .or_else(|| x.get("id").and_then(|y| y.as_str()))
                                .or_else(|| x.get("name").and_then(|y| y.as_str()))
                        })
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            if !active.is_empty() {
                skill_groups.push(ParsedGuideSkillGroup {
                    active_id: active,
                    support_ids: supports,
                });
            }
        }
    }

    Ok(ParsedGuide {
        title: title.clone(),
        provider: "PoE2 .build".to_string(),
        source_url: src.to_string(),
        stages: vec![ParsedGuideStage {
            name: title,
            min_level: 1,
            max_level: 100,
            passive_order,
            skill_groups,
            slot_affixes: HashMap::new(),
            notes: Vec::new(),
        }],
    })
}

fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let needle = format!("{attr}=\"");
    let (_, rest) = tag.split_once(&needle)?;
    let (val, _) = rest.split_once('"')?;
    Some(val)
}

fn extract_pob_xml_slot_affixes(xml: &str) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let Some((_, items_part)) = xml.split_once("<Items") else {
        return slot_affixes;
    };
    let items_sec = items_part
        .split_once("</Items>")
        .map(|(a, _)| a)
        .unwrap_or(items_part);
    let items_hdr = items_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
    let active_set_id = extract_xml_attr(items_hdr, "activeItemSet").unwrap_or("1");

    // 1. Collect all <Item id="N">raw text</Item>
    let mut items_by_id: HashMap<&str, &str> = HashMap::new();
    for chunk in items_sec.split("<Item ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        let Some(id) = extract_xml_attr(hdr, "id") else {
            continue;
        };
        let body = rest.split_once("</Item>").map(|(a, _)| a).unwrap_or(rest);
        items_by_id.insert(id, body);
    }
    if items_by_id.is_empty() {
        return slot_affixes;
    }

    // 2. Pick active <ItemSet> (fallback to first <ItemSet>, or direct <Slot>s)
    let mut slot_scope: &str = items_sec;
    let mut first_set: Option<&str> = None;
    let mut found_active = false;
    for chunk in items_sec.split("<ItemSet ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        let body = rest.split_once("</ItemSet>").map(|(a, _)| a).unwrap_or(rest);
        if first_set.is_none() {
            first_set = Some(body);
        }
        if extract_xml_attr(hdr, "id") == Some(active_set_id) {
            slot_scope = body;
            found_active = true;
            break;
        }
    }
    if !found_active
        && let Some(fs) = first_set {
            slot_scope = fs;
        }

    // 3. Extract target affixes per equipped slot
    for chunk in slot_scope.split("<Slot ").skip(1) {
        let stag = chunk.split_once('>').map(|(a, _)| a).unwrap_or(chunk);
        let Some(slot_name) = extract_xml_attr(stag, "name") else {
            continue;
        };
        if slot_name.contains("Flask")
            || slot_name.contains("Charm")
            || slot_name.contains("Swap")
            || slot_name.contains("Set 3")
            || slot_name.contains("Socket")
            || slot_name.starts_with("Jewel")
        {
            continue;
        }
        let Some(item_id) = extract_xml_attr(stag, "itemId") else {
            continue;
        };
        if item_id == "0" || item_id.is_empty() {
            continue;
        }
        let Some(raw_item) = items_by_id.get(item_id) else {
            continue;
        };

        let norm_slot = normalize_pob_slot(slot_name);
        let entry = slot_affixes.entry(norm_slot).or_default();

        let lines: Vec<&str> = raw_item
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        let mut is_unique = false;
        let mut name_line: Option<&str> = None;
        for (i, line) in lines.iter().enumerate() {
            if let Some(r) = line.strip_prefix("Rarity:")
                && r.trim().eq_ignore_ascii_case("unique") {
                    is_unique = true;
                    if let Some(next) = lines.get(i + 1) {
                        name_line = Some(next);
                    }
                }
        }
        if is_unique
            && let Some(uname) = name_line {
                let tag = format!("Unique: {uname}");
                if !entry.contains(&tag) {
                    entry.push(tag);
                }
            }

        for line in lines {
            // Strip PoB XML tag prefixes like "{tags:life}{range:0.5}"
            let clean = if line.starts_with('{') {
                line.rsplit_once('}').map(|(_, r)| r.trim()).unwrap_or(line)
            } else {
                line
            };
            if let Some(human) = humanize_pob_mod_line(clean)
                && !entry.iter().any(|x| x == human) {
                    entry.push(human.to_string());
                }
        }
    }

    slot_affixes
}

fn parse_pob_xml_guide(xml: &str, src: &str, provider: &str) -> Result<ParsedGuide> {
    let title = extract_xml_attr(xml, "className")
        .map(|c| {
            let asc = extract_xml_attr(xml, "ascendClassName").unwrap_or("");
            if !asc.is_empty() && asc != "None" {
                format!("{c} ({asc})")
            } else {
                c.to_string()
            }
        })
        .unwrap_or_else(|| format!("{provider} Guide"));

    // Extract skills from <Skills> section, respecting activeSkillSet when <SkillSet> blocks exist
    let mut skill_groups = Vec::new();
    if let Some((_, skills_part)) = xml.split_once("<Skills") {
        let skills_sec = skills_part
            .split_once("</Skills>")
            .map(|(a, _)| a)
            .unwrap_or(skills_part);
        let skills_hdr = skills_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
        let active_set_id = extract_xml_attr(skills_hdr, "activeSkillSet").unwrap_or("1");

        let mut skill_scope: &str = skills_sec;
        let mut first_set: Option<&str> = None;
        let mut found_active = false;
        for chunk in skills_sec.split("<SkillSet ").skip(1) {
            let Some((hdr, rest)) = chunk.split_once('>') else {
                continue;
            };
            let body = rest
                .split_once("</SkillSet>")
                .map(|(a, _)| a)
                .unwrap_or(rest);
            if first_set.is_none() {
                first_set = Some(body);
            }
            if extract_xml_attr(hdr, "id") == Some(active_set_id) {
                skill_scope = body;
                found_active = true;
                break;
            }
        }
        if !found_active
            && let Some(fs) = first_set {
                skill_scope = fs;
            }

        for chunk in skill_scope.split("<Skill ").skip(1) {
            let block = chunk
                .split_once("</Skill>")
                .map(|(a, _)| a)
                .unwrap_or(chunk);
            // Check enabled="false" ONLY on the opening <Skill ...> tag, not inner <Gem/> elements!
            let (skill_tag, skill_body) = block.split_once('>').unwrap_or((block, ""));
            if skill_tag.contains("enabled=\"false\"") {
                continue;
            }
            let mut active = String::new();
            let mut supports = Vec::new();
            for gem_chunk in skill_body.split("<Gem ").skip(1) {
                let gtag = gem_chunk
                    .split_once('>')
                    .map(|(a, _)| a)
                    .unwrap_or(gem_chunk);
                if gtag.contains("enabled=\"false\"") {
                    continue;
                }
                let gname = extract_xml_attr(gtag, "nameSpec")
                    .or_else(|| extract_xml_attr(gtag, "gemId"))
                    .unwrap_or("")
                    .to_string();
                if gname.is_empty() {
                    continue;
                }
                let is_sup = gtag.contains("SupportGem") || gname.ends_with("Support");
                if active.is_empty() && !is_sup {
                    active = gname;
                } else {
                    supports.push(gname);
                }
            }
            if !active.is_empty() {
                skill_groups.push(ParsedGuideSkillGroup {
                    active_id: active,
                    support_ids: supports,
                });
            }
        }
    }

    // Extract slot target affixes from <Items> / <Slot>
    let slot_affixes = extract_pob_xml_slot_affixes(xml);

    // Extract each <Spec ... nodes="..."> as a stage, passing the real spec count as total
    let spec_chunks: Vec<&str> = xml.split("<Spec ").skip(1).collect();
    let total_specs = spec_chunks.len();
    let mut stages = Vec::with_capacity(total_specs.max(1));
    for (idx, chunk) in spec_chunks.into_iter().enumerate() {
        let stag = chunk.split_once('>').map(|(a, _)| a).unwrap_or(chunk);
        let sname = extract_xml_attr(stag, "title")
            .filter(|s| !s.is_empty())
            .unwrap_or("Main Tree")
            .to_string();
        let nodes_str = extract_xml_attr(stag, "nodes").unwrap_or("");
        let passive_order: Vec<i64> = nodes_str
            .split(',')
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();
        let (min_l, max_l) = infer_stage_level_range(&sname, idx, total_specs);
        stages.push(ParsedGuideStage {
            name: sname,
            min_level: min_l,
            max_level: max_l,
            passive_order,
            skill_groups: skill_groups.clone(),
            slot_affixes: slot_affixes.clone(),
            notes: Vec::new(),
        });
    }

    if stages.is_empty() {
        stages.push(ParsedGuideStage {
            name: "Main".into(),
            min_level: 1,
            max_level: 100,
            passive_order: Vec::new(),
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        });
    }

    Ok(ParsedGuide {
        title,
        provider: provider.to_string(),
        source_url: src.to_string(),
        stages,
    })
}

fn try_parse_mobalytics_html(html: &str, src: &str) -> Option<ParsedGuide> {
    let (_, rest) = html.split_once("id=\"__NEXT_DATA__\"")?;
    let (_, after_gt) = rest.split_once('>')?;
    let (json_str, _) = after_gt.split_once("</script>")?;
    let val: Value = serde_json::from_str(json_str).ok()?;
    let title = val
        .pointer("/props/pageProps/title")
        .or_else(|| val.pointer("/props/pageProps/build/name"))
        .and_then(|v| v.as_str())
        .unwrap_or("Mobalytics Build")
        .to_string();

    let mut passive_order = Vec::new();
    if let Some(arr) = val
        .pointer("/props/pageProps/build/passives")
        .and_then(|v| v.as_array())
    {
        for p in arr {
            if let Some(id) = p
                .as_i64()
                .or_else(|| p.get("hash").and_then(|v| v.as_i64()))
            {
                passive_order.push(id);
            }
        }
    }

    let mut skill_groups = Vec::new();
    if let Some(arr) = val
        .pointer("/props/pageProps/build/skills")
        .and_then(|v| v.as_array())
    {
        for grp in arr {
            let active = grp
                .get("id")
                .or_else(|| grp.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let supports: Vec<String> = grp
                .get("supports")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str()
                                .or_else(|| x.get("id").and_then(|y| y.as_str()))
                                .or_else(|| x.get("name").and_then(|y| y.as_str()))
                        })
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            if !active.is_empty() {
                skill_groups.push(ParsedGuideSkillGroup {
                    active_id: active,
                    support_ids: supports,
                });
            }
        }
    }

    let guide = ParsedGuide {
        title: title.clone(),
        provider: "Mobalytics".to_string(),
        source_url: src.to_string(),
        stages: vec![ParsedGuideStage {
            name: title,
            min_level: 1,
            max_level: 100,
            passive_order,
            skill_groups,
            slot_affixes: HashMap::new(),
            notes: vec!["Loaded from Mobalytics page metadata.".into()],
        }],
    };
    if guide_has_content(&guide) {
        Some(guide)
    } else {
        None
    }
}

pub fn humanize_gem_id(raw: &str) -> String {
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let trimmed = base
        .trim_start_matches("SkillGem")
        .trim_start_matches("SupportGem");
    if trimmed.is_empty() {
        return base.to_string();
    }
    let mut out = String::new();
    for (i, ch) in trimmed.chars().enumerate() {
        if i > 0 && ch.is_uppercase() {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

pub fn pick_stage_index(
    guide: &ParsedGuide,
    char_level: i64,
    override_stage: Option<usize>,
) -> usize {
    if let Some(idx) = override_stage
        && idx < guide.stages.len() {
            return idx;
        }
    if char_level > 0 {
        for (i, st) in guide.stages.iter().enumerate() {
            if char_level >= st.min_level && char_level <= st.max_level {
                return i;
            }
        }
    }
    0
}

pub fn compute_guide_progress(
    guide: &ParsedGuide,
    snap: &BuildSnapshotLite,
    stage_idx: usize,
    node_meta: &HashMap<i64, ResolvedNodeMeta>,
    gem_meta: &HashMap<String, ResolvedGemMeta>,
) -> GuideProgress {
    let stage = guide
        .stages
        .get(stage_idx)
        .or_else(|| guide.stages.first());
    let Some(st) = stage else {
        return GuideProgress::default();
    };

    let mut allocated_in_stage = 0usize;
    let mut next_nodes = Vec::new();
    for &nid in &st.passive_order {
        if snap.allocated_node_ids.contains(&nid) {
            allocated_in_stage += 1;
        } else if next_nodes.len() < 8 {
            if let Some(m) = node_meta.get(&nid) {
                next_nodes.push(GuidePassiveNode {
                    id: m.id,
                    name: m.name.clone(),
                    node_type: m.node_type.clone(),
                    stats: m.stats.clone(),
                });
            } else {
                next_nodes.push(GuidePassiveNode {
                    id: nid,
                    name: format!("Node #{nid}"),
                    node_type: "Small".into(),
                    stats: Vec::new(),
                });
            }
        }
    }

    let mut skill_groups = Vec::new();
    for grp in &st.skill_groups {
        let active_name = gem_meta
            .get(&grp.active_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| humanize_gem_id(&grp.active_id));
        let active_eq = is_gem_equipped(snap, &grp.active_id, &active_name);
        let supports = grp
            .support_ids
            .iter()
            .map(|sid| {
                let sname = gem_meta
                    .get(sid)
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| humanize_gem_id(sid));
                let eq = is_gem_equipped(snap, sid, &sname);
                GuideSkillCheck {
                    name: sname,
                    is_support: true,
                    equipped: eq,
                }
            })
            .collect();
        skill_groups.push(GuideSkillGroupCheck {
            active_name,
            active_equipped: active_eq,
            supports,
        });
    }

    GuideProgress {
        guide_title: guide.title.clone(),
        provider: guide.provider.clone(),
        source_url: guide.source_url.clone(),
        stage_names: guide.stages.iter().map(|s| s.name.clone()).collect(),
        active_stage_index: stage_idx,
        active_stage_name: st.name.clone(),
        allocated_in_stage,
        total_in_stage: st.passive_order.len(),
        next_nodes,
        skill_groups,
        slot_target_affixes: st.slot_affixes.clone(),
        notes: st.notes.clone(),
    }
}

fn is_gem_equipped(snap: &BuildSnapshotLite, raw_id: &str, name: &str) -> bool {
    let idl = raw_id.trim().to_lowercase();
    if !idl.is_empty() && snap.equipped_gem_ids_lower.contains(&idl) {
        return true;
    }
    let nl = name.trim().to_lowercase();
    let nl_nosup = nl.trim_end_matches(" support").trim();
    if nl_nosup.is_empty() {
        return false;
    }
    if snap.equipped_gem_names_lower.contains(&nl)
        || snap.equipped_gem_names_lower.contains(nl_nosup)
    {
        return true;
    }
    snap.equipped_gem_names_lower.iter().any(|g| {
        let g_nosup = g.trim_end_matches(" support").trim();
        g == &nl
            || g_nosup == nl_nosup
            || (nl_nosup.len() >= 3
                && g.starts_with(nl_nosup)
                && g.as_bytes().get(nl_nosup.len()) == Some(&b' '))
    })
}

pub fn evaluate_item_against_guide(
    guide: &ParsedGuide,
    stage_idx: usize,
    slot: &str,
    item_meta: &ItemMeta,
) -> Option<GuideItemMatch> {
    let st = guide.stages.get(stage_idx)?;
    let norm_slot = normalize_pob_slot(slot);
    let targets = st.slot_affixes.get(&norm_slot)?;
    if targets.is_empty() {
        return None;
    }

    let mod_blob = item_meta
        .props
        .mods
        .iter()
        .map(|m| m.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let title_low = item_meta.item_name.to_lowercase();

    let mut matched = Vec::new();
    let mut missing = Vec::new();
    for target in targets {
        let hit = if let Some(uname) = target.strip_prefix("Unique: ") {
            title_low.contains(&uname.to_lowercase())
        } else {
            item_has_affix(&mod_blob, item_meta, target)
        };
        if hit {
            matched.push(target.clone());
        } else {
            missing.push(target.clone());
        }
    }

    let pct = ((matched.len() as f64 / targets.len() as f64) * 100.0).round() as i64;
    let summary = if matched.is_empty() {
        format!(
            "0/{} {} goals ({})",
            targets.len(),
            st.name,
            targets.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
        )
    } else if missing.is_empty() {
        format!(
            "Perfect match ({}/{}) for {}!",
            matched.len(),
            targets.len(),
            st.name
        )
    } else {
        format!(
            "Matches {}/{} ({}) · wants {}",
            matched.len(),
            targets.len(),
            matched.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
            missing.iter().take(2).cloned().collect::<Vec<_>>().join(", ")
        )
    };

    Some(GuideItemMatch {
        guide_name: guide.title.clone(),
        stage_name: st.name.clone(),
        slot_priorities: targets.clone(),
        matched_affixes: matched,
        missing_affixes: missing,
        match_pct: pct,
        summary,
    })
}

fn item_has_affix(mods: &str, meta: &ItemMeta, target: &str) -> bool {
    let pos_lines: Vec<String> = mods
        .lines()
        .map(|l| l.trim().to_lowercase())
        .filter(|l| !l.is_empty() && !crate::affix::is_downside_mod(l))
        .collect();
    let pos = pos_lines.join("\n");
    let any_line = |pred: fn(&str) -> bool| pos_lines.iter().any(|l| pred(l));

    match target {
        "Maximum Life" => pos.contains("maximum life"),
        "Armour" => meta.props.armour > 0.0 || pos.contains("armour"),
        "Armour applies to Ele" => any_line(|l| l.contains("armour") && l.contains("elemental")),
        "Block Chance" => meta.props.block_chance > 0.0 || pos.contains("block"),
        "Movement Speed" => pos.contains("movement speed"),
        "Fire Resistance" => {
            pos.contains("fire resistance") || pos.contains("all elemental resistances")
        }
        "Cold Resistance" => {
            pos.contains("cold resistance") || pos.contains("all elemental resistances")
        }
        "Lightning Resistance" => {
            pos.contains("lightning resistance") || pos.contains("all elemental resistances")
        }
        "Chaos Resistance" => pos.contains("chaos resistance"),
        "Elemental Resistances" => {
            pos.contains("elemental resistance")
                || pos.contains("fire resistance")
                || pos.contains("cold resistance")
                || pos.contains("lightning resistance")
        }
        "Spirit" => pos.contains("spirit"),
        "Energy Shield" => meta.props.energy_shield > 0.0 || pos.contains("energy shield"),
        "Evasion" => meta.props.evasion > 0.0 || pos.contains("evasion"),
        "Attack Speed" => pos.contains("attack speed"),
        "Cast Speed" => pos.contains("cast speed"),
        "Critical Chance" => pos.contains("critical"),
        "Critical Damage" => pos.contains("critical damage"),
        "Accuracy" => pos.contains("accuracy"),
        "Physical Damage" => meta.props.phys_dps > 0.0 || pos.contains("physical damage"),
        "Elemental Damage" => {
            meta.props.ele_dps > 0.0
                || pos.contains("fire damage")
                || pos.contains("cold damage")
                || pos.contains("lightning damage")
                || pos.contains("elemental damage")
        }
        "+Skill Levels" => pos.contains("level of all"),
        "Strength" => pos.contains("strength") || pos.contains("all attributes"),
        "Dexterity" => pos.contains("dexterity") || pos.contains("all attributes"),
        "Intelligence" => pos.contains("intelligence") || pos.contains("all attributes"),
        "All Attributes" => pos.contains("all attributes"),
        "Light Radius" => pos.contains("light radius"),
        "Life Regen" => any_line(|l| l.contains("regenerate") && l.contains("life")),
        "Life Leech" => any_line(|l| l.contains("leech") && l.contains("life")),
        "Mana Regen" => pos.contains("mana regeneration"),
        "Item Rarity" => pos.contains("rarity of items"),
        "Area of Effect" => pos.contains("area of effect"),
        "Thorns" => pos.contains("thorns"),
        "Stun" => pos.contains("stun"),
        other => pos.contains(&other.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_urls_handles_raw_www_http_and_queries() {
        assert_eq!(
            resolve_pob_site_raw_url("http://www.pobb.in/abc123/?foo=1#bar"),
            Some(("pobb.in".into(), "https://pobb.in/pob/abc123".into()))
        );
        assert_eq!(
            resolve_pob_site_raw_url("https://poe.ninja/poe2/pob/raw/xyz99?t=1"),
            Some((
                "poe.ninja".into(),
                "https://poe.ninja/poe2/pob/raw/xyz99".into()
            ))
        );
        assert_eq!(
            resolve_pob_site_raw_url("https://poe2db.tw/pob/deadbeef/raw#top"),
            Some((
                "poe2db.tw".into(),
                "https://poe2db.tw/pob/deadbeef/raw".into()
            ))
        );
    }

    #[test]
    fn maxroll_html_skips_generic_create_link() {
        let html = r#"<a href="/poe2/planner/create">Create</a><iframe src="https://maxroll.gg/poe2/planner/abc12345"></iframe>"#;
        assert_eq!(
            extract_maxroll_planner_id_from_html(html),
            Some("abc12345".into())
        );
    }

    #[test]
    fn pob_xml_keeps_skill_with_disabled_gem_and_parses_items_and_specs() {
        let xml = r#"
<PathOfBuilding2>
  <Build className="Warrior" ascendClassName="Titan"/>
  <Tree>
    <Spec title="Starter" nodes="1,2"/>
    <Spec title="Endgame" nodes="1,2,3,4"/>
  </Tree>
  <Skills>
    <Skill enabled="true">
      <Gem nameSpec="Shield Wall" enabled="true"/>
      <Gem nameSpec="Disabled Optional Support" enabled="false"/>
      <Gem nameSpec="Brutality" gemId="SupportGemBrutality" enabled="true"/>
    </Skill>
    <Skill enabled="false">
      <Gem nameSpec="Disabled Skill" enabled="true"/>
    </Skill>
  </Skills>
  <Items activeItemSet="1">
    <Item id="1">
Rarity: RARE
Wind Stride
Iron Greaves
25% increased Movement Speed
+50 to maximum Life
+30% to Fire Resistance
    </Item>
    <ItemSet id="1">
      <Slot name="Boots" itemId="1"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
        let g = parse_pob_xml_guide(xml, "test.xml", "PoB XML").unwrap();
        assert_eq!(g.stages.len(), 2);
        assert_eq!(g.stages[0].min_level, 1);
        assert_eq!(g.stages[0].max_level, 21);
        assert_eq!(g.stages[1].min_level, 65);
        assert_eq!(g.stages[1].max_level, 100);
        assert_eq!(g.stages[0].skill_groups.len(), 1);
        assert_eq!(g.stages[0].skill_groups[0].active_id, "Shield Wall");
        assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Brutality"]);
        let boots = g.stages[0].slot_affixes.get("Boots").unwrap();
        assert!(boots.contains(&"Movement Speed".to_string()));
        assert!(boots.contains(&"Maximum Life".to_string()));
        assert!(boots.contains(&"Fire Resistance".to_string()));
    }

    #[test]
    fn gem_matching_avoids_partial_word_and_empty_false_positives() {
        let mut snap = BuildSnapshotLite::default();
        snap.equipped_gem_names_lower
            .insert("raging spirits".into());
        snap.equipped_gem_names_lower.insert("archmage".into());
        snap.equipped_gem_names_lower.insert("brutality".into());

        assert!(!is_gem_equipped(&snap, "", ""));
        assert!(!is_gem_equipped(&snap, "", "Rage Support"));
        assert!(!is_gem_equipped(&snap, "", "Arc"));
        assert!(is_gem_equipped(&snap, "", "Brutality Support"));
    }

    #[test]
    fn pob_xml_respects_active_skill_set() {
        let xml = r#"
<PathOfBuilding2>
  <Build className="Warrior" ascendClassName="Titan"/>
  <Skills activeSkillSet="2">
    <SkillSet id="1">
      <Skill enabled="true">
        <Gem nameSpec="Rolling Slam" enabled="true"/>
      </Skill>
    </SkillSet>
    <SkillSet id="2">
      <Skill enabled="true">
        <Gem nameSpec="Shield Wall" enabled="true"/>
        <Gem nameSpec="Brutality" gemId="SupportGemBrutality" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
</PathOfBuilding2>"#;
        let g = parse_pob_xml_guide(xml, "sets.xml", "PoB XML").unwrap();
        assert_eq!(g.stages[0].skill_groups.len(), 1);
        assert_eq!(g.stages[0].skill_groups[0].active_id, "Shield Wall");
        assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Brutality"]);
    }

    #[test]
    fn item_has_affix_ignores_negative_and_reduced_mods() {
        let meta = ItemMeta::default();
        assert!(!item_has_affix(
            "-15% to Fire Resistance",
            &meta,
            "Fire Resistance"
        ));
        assert!(!item_has_affix(
            "-15% to Fire Resistance",
            &meta,
            "Elemental Resistances"
        ));
        assert!(!item_has_affix(
            "5% reduced Movement Speed",
            &meta,
            "Movement Speed"
        ));
        assert!(!item_has_affix("10% less Armour", &meta, "Armour"));

        let mixed = "-15% to Fire Resistance\n+30% to Cold Resistance";
        assert!(!item_has_affix(mixed, &meta, "Fire Resistance"));
        assert!(item_has_affix(mixed, &meta, "Cold Resistance"));
        assert!(item_has_affix(mixed, &meta, "Elemental Resistances"));
    }

    #[test]
    fn mobalytics_html_without_build_data_returns_none() {
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"title":"Empty Build"}}}</script></html>"#;
        assert!(try_parse_mobalytics_html(html, "https://mobalytics.gg/poe-2/builds/x").is_none());
    }
}
