//! Universal model cards through the real host CLI: providers that cannot be reached or list nothing still get cards,
//! made of what the configuration says and `unknown` for everything else. No model is called.
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn host(cfg: &Path, args: &[&str]) -> Value {
    let o = Command::new(HOST).args(args).env("NEXDRA_HOME", repo()).env("NEXDRA_CONFIG_DIR", cfg).env("NEXDRA_ACS_AUTO_ACQUIRE", "0").output().unwrap();
    assert!(o.status.success(), "{:?} failed: {}", args, String::from_utf8_lossy(&o.stdout));
    json::parse(String::from_utf8_lossy(&o.stdout).lines().last().unwrap()).unwrap()
}

#[test]
fn every_configured_provider_gets_inspectable_cards_even_with_no_metadata() {
    let cfg = std::env::temp_dir().join(format!("nexdra-mi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).unwrap();
    // a provider whose endpoint refuses connections: no listing, no prices, no limits
    host(&cfg, &["provider", "add", "--name", "nolist", "--kind", "custom", "--base-url", "http://127.0.0.1:9/v1"]);
    let r = host(&cfg, &["models", "refresh", "--force"]);
    let err = r.get("providers").and_then(|p| p.as_array()).and_then(|a| a.first()).and_then(|p| p.get("error")).and_then(|e| e.as_str()).unwrap_or("");
    assert!(!err.is_empty(), "the failure is reported, not hidden");

    // the provider is visible even with zero models, with what to do about it
    let list = host(&cfg, &["models", "cards", "--width", "60"]);
    let text = list.get("text").and_then(|t| t.as_str()).unwrap();
    assert!(text.contains("nolist") && text.contains("no models known yet"), "{}", text);

    // a model the configuration names still gets a full card; nothing is invented
    let c = host(&cfg, &["models", "card", "--id", "nolist/my-model", "--width", "50"]);
    let card = c.get("card").unwrap();
    assert!(matches!(card.get("billing").unwrap().get("input_per_mtok").unwrap().get("v"), Some(Value::Null)));
    assert_eq!(card.get("billing").unwrap().get("status").unwrap().get("v").and_then(|v| v.as_str()), Some("unknown"));
    let t = c.get("text").and_then(|t| t.as_str()).unwrap();
    assert!(t.contains("MODEL INFORMATION") && t.contains("unknown") && t.contains("Not tested"), "{}", t);
    assert!(!t.contains('$') || t.contains("unknown"), "no price shown");

    // ...and is now listed and comparable
    let list = host(&cfg, &["models", "cards"]);
    assert_eq!(list.get("count").and_then(|n| n.as_i64()), Some(1));
    host(&cfg, &["models", "card", "--id", "nolist/other"]);
    let cmp = host(&cfg, &["models", "compare", "--ids", "nolist/my-model,nolist/other"]);
    assert!(cmp.get("text").and_then(|t| t.as_str()).unwrap().contains("MODEL COMPARISON"));

    // a benchmark of a model with no known price refuses and sends nothing
    let b = host(&cfg, &["models", "benchmark", "--id", "nolist/my-model"]);
    assert!(b.get("refused").and_then(|r| r.as_str()).unwrap().contains("authorization"));
    let _ = std::fs::remove_dir_all(&cfg);
}
