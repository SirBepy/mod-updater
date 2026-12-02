//! What each non-Modrinth launcher records about an instance: loader, Minecraft version and
//! when it was last played. Anything unreadable is simply unknown.

use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub minecraft: Option<String>,
    /// Lowercase: `fabric`, `forge`, `vanilla`...
    pub loader: Option<String>,
    /// Unix seconds.
    pub last_played: Option<u64>,
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// Seconds since 1970 for `2026-12-01T19:09:05...`, read as UTC (offsets are ignored:
/// these times are only compared with each other).
pub fn iso_time(s: &str) -> Option<u64> {
    let num = |from: usize, to: usize| s.get(from..to)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    // Days from civil date (Howard Hinnant's algorithm), with the year starting in March.
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((mo + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    u64::try_from(days * 86400 + h * 3600 + mi * 60 + sec).ok().filter(|t| *t > 0)
}

/// Prism: `instance.cfg` (`lastLaunchTime` in milliseconds) and `mmc-pack.json`.
pub fn prism(instance: &Path) -> Meta {
    let cfg = std::fs::read_to_string(instance.join("instance.cfg")).unwrap_or_default();
    let last_played = cfg
        .lines()
        .find_map(|l| l.trim().strip_prefix("lastLaunchTime="))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|ms| ms / 1000)
        .filter(|t| *t > 0);
    let mut m = Meta { last_played, ..Meta::default() };
    if let Some(pack) = json(&instance.join("mmc-pack.json")) {
        for c in pack["components"].as_array().into_iter().flatten() {
            match c["uid"].as_str() {
                Some("net.minecraft") => m.minecraft = text(&c["version"]),
                Some("net.fabricmc.fabric-loader") => m.loader = Some("fabric".into()),
                Some("net.minecraftforge") => m.loader = Some("forge".into()),
                Some("net.neoforged") => m.loader = Some("neoforge".into()),
                Some("org.quiltmc.quilt-loader") => m.loader = Some("quilt".into()),
                _ => {}
            }
        }
        if m.minecraft.is_some() && m.loader.is_none() {
            m.loader = Some("vanilla".into());
        }
    }
    m
}

/// CurseForge: `minecraftinstance.json` inside the instance.
pub fn curseforge(instance: &Path) -> Meta {
    let Some(v) = json(&instance.join("minecraftinstance.json")) else { return Meta::default() };
    let loader = text(&v["baseModLoader"]["name"])
        .and_then(|n| n.split('-').next().map(str::to_ascii_lowercase));
    Meta {
        minecraft: text(&v["gameVersion"]).or_else(|| text(&v["baseModLoader"]["minecraftVersion"])),
        loader,
        last_played: v["lastPlayed"].as_str().and_then(iso_time),
    }
}

/// `fabric-loader-0.19.5-26.3` is Fabric on 26.3; a bare version is vanilla.
fn version_id(id: &str) -> (Option<String>, Option<String>) {
    if let Some(rest) = id.strip_prefix("fabric-loader-") {
        return (Some("fabric".into()), rest.split_once('-').map(|(_, mc)| mc.to_string()));
    }
    if id.starts_with(|c: char| c.is_ascii_digit()) && !id.contains("forge") {
        return (Some("vanilla".into()), Some(id.to_string()));
    }
    (None, None)
}

/// The official launcher: one entry per game folder named in `launcher_profiles.json`
/// (`None` = `.minecraft` itself). A folder shared by several profiles is described by its
/// most recently used Fabric profile, else its most recently used one.
pub fn vanilla(minecraft_dir: &Path) -> Vec<(Option<PathBuf>, Meta)> {
    let Some(v) = json(&minecraft_dir.join("launcher_profiles.json")) else { return Vec::new() };
    let mut out: Vec<(Option<PathBuf>, Meta)> = Vec::new();
    for p in v["profiles"].as_object().into_iter().flat_map(|o| o.values()) {
        let dir = text(&p["gameDir"]).map(PathBuf::from).filter(|d| d != minecraft_dir);
        let (loader, minecraft) = version_id(p["lastVersionId"].as_str().unwrap_or(""));
        let meta = Meta { minecraft, loader, last_played: p["lastUsed"].as_str().and_then(iso_time) };
        let rank = |m: &Meta| (m.loader.as_deref() == Some("fabric"), m.last_played);
        match out.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, old)) if rank(&meta) > rank(old) => *old = meta,
            Some(_) => {}
            None => out.push((dir, meta)),
        }
    }
    out
}

/// When the game last wrote its log here: the clue left when a launcher records nothing.
pub fn log_time(game_dir: &Path) -> Option<u64> {
    let t = std::fs::metadata(game_dir.join("logs").join("latest.log")).ok()?.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mu-meta-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn iso_times() {
        assert_eq!(iso_time("1970-01-01T00:00:01Z"), Some(1));
        assert_eq!(iso_time("2026-12-01T19:09:05.123Z"), Some(1796152145));
        assert_eq!(iso_time("2024-02-29T00:00:00+01:00"), Some(1709164800));
        assert_eq!(iso_time("never"), None);
    }

    #[test]
    fn reads_prism_and_curseforge() {
        let d = dir("pc");
        std::fs::write(d.join("instance.cfg"), "[General]\nname=x\nlastLaunchTime=1796152145999\n").unwrap();
        std::fs::write(
            d.join("mmc-pack.json"),
            r#"{"components":[{"uid":"net.minecraft","version":"26.3"},{"uid":"net.fabricmc.fabric-loader","version":"0.19.5"}]}"#,
        )
        .unwrap();
        let want = Meta { minecraft: Some("26.3".into()), loader: Some("fabric".into()), last_played: Some(1796152145) };
        assert_eq!(prism(&d), want);
        std::fs::write(
            d.join("minecraftinstance.json"),
            r#"{"gameVersion":"26.3","baseModLoader":{"name":"fabric-0.19.5-26.3"},"lastPlayed":"2026-12-01T19:09:05Z"}"#,
        )
        .unwrap();
        assert_eq!(curseforge(&d), want);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn reads_official_launcher_profiles() {
        let d = dir("vanilla");
        std::fs::write(
            d.join("launcher_profiles.json"),
            r#"{"profiles":{
              "a":{"lastVersionId":"fabric-loader-0.19.5-26.3","lastUsed":"2026-11-01T00:00:00Z"},
              "b":{"lastVersionId":"26.3","lastUsed":"2026-12-01T00:00:00Z"},
              "c":{"lastVersionId":"latest-release","gameDir":"D:\\other"}}}"#,
        )
        .unwrap();
        let got = vanilla(&d);
        let main = &got.iter().find(|(p, _)| p.is_none()).unwrap().1;
        assert_eq!((main.loader.as_deref(), main.minecraft.as_deref()), (Some("fabric"), Some("26.3")));
        assert!(got.iter().any(|(p, m)| p.as_deref() == Some(Path::new("D:\\other")) && m.loader.is_none()));
        std::fs::remove_dir_all(&d).ok();
    }
}
