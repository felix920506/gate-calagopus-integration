//! Which servers Gate can route (D16). Gate Lite forwards the Minecraft Java
//! handshake over TCP; a Calagopus panel also hosts Bedrock servers (UDP,
//! RakNet), other games and plain apps, which no hostname route can reach.
//!
//! Each egg is classified from what the panel already stores about it; an
//! admin can override the result per egg and per server.

use serde::{Deserialize, Serialize};

/// What the panel stores about an egg that says what it runs.
#[derive(Debug, Default, Clone)]
pub struct EggInfo {
    pub name: String,
    pub nest: String,
    /// `nest_eggs.features`: Java eggs carry `eula` and/or `java_version`.
    pub features: Vec<String>,
    /// Image references (the values of `nest_eggs.docker_images`).
    pub images: Vec<String>,
    /// `config_startup.done`: lines the console prints when the server is up.
    pub done: Vec<String>,
    /// The startup command(s).
    pub startup: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Routing {
    Route,
    Exclude,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Detected {
    pub routing: Routing,
    /// Short human-readable reason, shown next to the result.
    pub reason: String,
}

/// Bedrock servers, including ones written in Java (Nukkit) or packaged with
/// Java images (Geyser standalone): checked first, so their Java signals do
/// not count.
const BEDROCK: &[&str] =
    &["bedrock", "pocketmine", "nukkit", "geyser", "bds", "endstone", "liteloaderbds", "levilamina", "dragonfly"];

/// Java servers and Java-protocol proxies (Gate can forward to a proxy).
const JAVA_NAMES: &[&str] = &[
    "paper", "spigot", "bukkit", "purpur", "folia", "pufferfish", "leaf", "fabric", "forge", "neoforge", "quilt",
    "sponge", "mohist", "arclight", "magma", "velocity", "bungee", "waterfall", "travertine", "vanilla minecraft",
    "minecraft java", "curseforge", "modrinth", "ftb", "technic", "limbo",
];

const JAVA_IMAGES: &[&str] = &["java", "jdk", "jre", "temurin", "openj9", "graalvm", "zulu", "corretto", "eclipse-temurin"];

fn words(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn first_match<'a>(hay: &str, needles: &[&'a str]) -> Option<&'a str> {
    let hay = words(hay);
    needles.iter().copied().find(|n| {
        // whole-word for short needles ("bds", "leaf", "ftb"), substring otherwise
        if n.len() <= 4 {
            hay.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == *n)
        } else {
            hay.contains(n)
        }
    })
}

/// A Java server or proxy name at the start of a word of the egg name
/// ("PaperMC", "BungeeCord", "NeoForge" but not "Leaflet"); multi-word
/// names ("vanilla minecraft") as a phrase.
fn egg_name_match(egg_name: &str) -> Option<&'static str> {
    let hay = words(egg_name);
    let tokens: Vec<&str> = hay.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    JAVA_NAMES.iter().copied().find(|n| {
        if n.contains(' ') {
            hay.contains(n)
        } else if n.len() <= 4 {
            tokens.iter().any(|w| w == n)
        } else {
            tokens.iter().any(|w| w.starts_with(n))
        }
    })
}

/// Classifies an egg. Anything without a Minecraft Java signal is excluded:
/// a missed Java egg only means its servers are not queued for a hostname
/// until an admin overrides it, while a wrongly routed game server would get
/// a hostname that cannot work.
pub fn detect(egg: &EggInfo) -> Detected {
    let route = |r: String| Detected { routing: Routing::Route, reason: r };
    let exclude = |r: String| Detected { routing: Routing::Exclude, reason: r };
    let name = format!("{} {}", egg.nest, egg.name);

    if let Some(w) = first_match(&name, BEDROCK) {
        return exclude(format!("Bedrock edition (\"{w}\" in the name); Gate routes Java edition only"));
    }
    if let Some(f) = egg.features.iter().find(|f| *f == "eula" || *f == "java_version") {
        return route(format!("egg feature \"{f}\""));
    }
    if egg.done.iter().any(|d| d.contains("For help, type")) {
        return route("Minecraft Java startup message".into());
    }
    // a product name alone is weak ("Paperless-ngx", "Forgejo"): it needs a
    // Minecraft nest or "minecraft" in the egg's own name as well
    let minecraft = words(&name).contains("minecraft");
    if let Some(w) = egg_name_match(&egg.name).filter(|_| minecraft) {
        return route(format!("\"{w}\" in the egg name, in the Minecraft nest"));
    }
    if let Some(i) = egg.images.iter().find(|i| first_match(i, JAVA_IMAGES).is_some()) {
        if words(&egg.nest).contains("minecraft") {
            return route(format!("Java image {i} in the Minecraft nest"));
        }
    }
    if egg.startup.iter().any(|s| s.contains("-jar")) && words(&egg.nest).contains("minecraft") {
        return route("runs `java -jar` in the Minecraft nest".into());
    }
    exclude("no sign of a Minecraft Java server in the egg".into())
}

/// Where the effective decision came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Server,
    Egg,
    Detected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub routing: Routing,
    pub source: Source,
    pub reason: String,
}

/// Server override, then egg override, then detection.
pub fn decide(server: Option<Routing>, egg: Option<Routing>, detected: &Detected) -> Decision {
    match (server, egg) {
        (Some(r), _) => Decision { routing: r, source: Source::Server, reason: "set on this server".into() },
        (None, Some(r)) => Decision { routing: r, source: Source::Egg, reason: "set on this egg".into() },
        (None, None) => Decision { routing: detected.routing, source: Source::Detected, reason: detected.reason.clone() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn egg(nest: &str, name: &str) -> EggInfo {
        EggInfo { nest: nest.into(), name: name.into(), ..Default::default() }
    }

    #[test]
    fn pterodactyl_style_eggs() {
        // features as shipped in the Pterodactyl/Pelican Minecraft eggs
        let mut paper = egg("Minecraft", "Paper");
        paper.features = vec!["eula".into(), "java_version".into(), "pid_limit".into()];
        assert_eq!(detect(&paper).routing, Routing::Route);

        let mut velocity = egg("Minecraft", "Velocity");
        velocity.images = vec!["ghcr.io/pterodactyl/yolks:java_21".into()];
        assert_eq!(detect(&velocity).routing, Routing::Route);

        let mut custom = egg("Minecraft", "Our modpack");
        custom.done = vec![")! For help, type ".into()];
        assert_eq!(detect(&custom).routing, Routing::Route);

        let mut jar = egg("Minecraft", "Our modpack");
        jar.startup = vec!["java -Xmx{{SERVER_MEMORY}}M -jar {{SERVER_JARFILE}}".into()];
        assert_eq!(detect(&jar).routing, Routing::Route);
    }

    #[test]
    fn bedrock_wins_over_java_signals() {
        let mut nukkit = egg("Minecraft", "PowerNukkitX");
        nukkit.images = vec!["ghcr.io/pterodactyl/yolks:java_21".into()];
        nukkit.features = vec!["java_version".into()];
        let d = detect(&nukkit);
        assert_eq!(d.routing, Routing::Exclude, "{d:?}");
        assert_eq!(detect(&egg("Minecraft", "Vanilla Bedrock")).routing, Routing::Exclude);
        assert_eq!(detect(&egg("Minecraft", "PocketMine-MP")).routing, Routing::Exclude);
        assert_eq!(detect(&egg("Minecraft", "Geyser Standalone")).routing, Routing::Exclude);
        assert_eq!(detect(&egg("Minecraft", "LiteLoaderBDS")).routing, Routing::Exclude);
        assert_eq!(detect(&egg("Minecraft", "LiteLoader BDS")).routing, Routing::Exclude);
        // LiteLoader for Java is a Java mod loader, not the Bedrock one
        let mut lite = egg("Minecraft", "LiteLoader 1.12.2");
        lite.images = vec!["ghcr.io/pterodactyl/yolks:java_8".into()];
        assert_eq!(detect(&lite).routing, Routing::Route);
    }

    #[test]
    fn other_games_and_apps_are_excluded() {
        let mut rust = egg("Rust", "Rust");
        rust.images = vec!["ghcr.io/pterodactyl/games:rust".into()];
        assert_eq!(detect(&rust).routing, Routing::Exclude);
        let mut bot = egg("Generic", "Java bot");
        bot.images = vec!["ghcr.io/pterodactyl/yolks:java_17".into()];
        bot.startup = vec!["java -jar bot.jar".into()];
        // a Java image outside the Minecraft nest is not enough
        assert_eq!(detect(&bot).routing, Routing::Exclude);
        // a plain Java image in the Minecraft nest is
        bot.nest = "Minecraft".into();
        assert_eq!(detect(&bot).routing, Routing::Route);
        // short needles match whole words only: "leaf" is not "leaflet"
        assert_eq!(detect(&egg("Apps", "Leaflet tiles")).routing, Routing::Exclude);
        // a Java product name needs a Minecraft context
        assert_eq!(detect(&egg("Apps", "Paperless-ngx")).routing, Routing::Exclude);
        assert_eq!(detect(&egg("Git", "Forgejo")).routing, Routing::Exclude);
        assert_eq!(detect(&egg("Minecraft", "BungeeCord")).routing, Routing::Route);
        assert_eq!(detect(&egg("Minecraft", "Paper")).routing, Routing::Route);
        assert_eq!(detect(&egg("Proxies", "Velocity Minecraft proxy")).routing, Routing::Route);
        assert_eq!(detect(&egg("Proxies", "Velocity")).routing, Routing::Exclude);
    }

    #[test]
    fn overrides() {
        let det = Detected { routing: Routing::Exclude, reason: "x".into() };
        assert_eq!(decide(None, None, &det).source, Source::Detected);
        assert_eq!(decide(None, Some(Routing::Route), &det).routing, Routing::Route);
        let d = decide(Some(Routing::Exclude), Some(Routing::Route), &det);
        assert_eq!((d.routing, d.source), (Routing::Exclude, Source::Server));
    }
}
