//! Real filter lists, when given: LUMIWEB_ABP_LISTS="easylist.txt:easyprivacy.txt"
//! cargo test --release --test abp_lists -- --nocapture --ignored

use std::time::Instant;

use lumi_webext::cosmetic::Cosmetic;
use lumi_webext::dnr::RuleSet;
use lumi_webext::{Decision, Request, ResourceType};
use url::Url;

#[test]
#[ignore]
fn real_lists() {
    let Ok(paths) = std::env::var("LUMIWEB_ABP_LISTS") else { return };
    let mut rules = RuleSet::default();
    let mut cosmetic = Cosmetic::default();
    let start = Instant::now();
    for path in paths.split(':') {
        let text = std::fs::read_to_string(path).unwrap();
        let stats = rules.add_abp(&text, &mut cosmetic);
        println!("{path}: {stats:?}");
    }
    println!("loaded {} rules, {} selectors in {:?}", rules.len(), cosmetic.len(), start.elapsed());

    let urls = [
        ("https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js", ResourceType::Script, true),
        ("https://www.google-analytics.com/analytics.js", ResourceType::Script, true),
        ("https://connect.facebook.net/en_US/fbevents.js", ResourceType::Script, true),
        ("https://code.jquery.com/jquery-3.7.1.min.js", ResourceType::Script, false),
        ("https://upload.wikimedia.org/wikipedia/commons/a/a9/Example.jpg", ResourceType::Image, false),
        ("https://www.youtube.com/s/player/abc/player_ias.vflset/pl_PL/base.js", ResourceType::Script, false),
    ];
    let start = Instant::now();
    let rounds = 2000;
    for _ in 0..rounds {
        for (u, kind, _) in &urls {
            let url = Url::parse(u).unwrap();
            let _ = rules.decide(&Request { url: &url, method: "GET", resource_type: *kind, initiator: Some("example.org") });
        }
    }
    println!("decide: {:?} per request", start.elapsed() / (rounds * urls.len() as u32));
    for (u, kind, blocked) in &urls {
        let url = Url::parse(u).unwrap();
        let d = rules.decide(&Request { url: &url, method: "GET", resource_type: *kind, initiator: Some("example.org") });
        println!("{d:?} {u}");
        assert_eq!(d == Decision::Block, *blocked, "{u}");
    }
    let start = Instant::now();
    let css = cosmetic.css_for("onet.pl");
    println!("css for onet.pl: {} KB in {:?}", css.len() / 1024, start.elapsed());
}
