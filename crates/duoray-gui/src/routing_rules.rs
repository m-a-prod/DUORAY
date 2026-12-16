//! Presentation and validation for the routing editor. A draft belongs to the
//! dialog only. The stored profile stays in Xray's original multi-field format.

use crate::i18n::tr;
use crate::{RuleDraft, RuleHelp, RuleRow};
use duoray_core::routing::{Action, RouteRule};
use slint::{Model, ModelRc, SharedString, VecModel};

const NETWORKS: [&str; 3] = ["", "tcp", "udp"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Suffix,
    Exact,
    Keyword,
    Regexp,
    GeoSite,
    Address,
    GeoIp,
    Transport,
    Combined,
}

use Kind::*;

const KINDS: [Kind; 9] = [Suffix, Exact, Keyword, GeoSite, Address, GeoIp, Transport, Regexp, Combined];

impl Kind {
    fn index(self) -> i32 {
        KINDS.iter().position(|k| *k == self).unwrap() as i32
    }

    fn name(self) -> &'static str {
        match self {
            Suffix => tr("Домен и поддомены"),
            Exact => tr("Точный домен"),
            Keyword => tr("Слово в домене"),
            Regexp => tr("Регулярное выражение"),
            GeoSite => "GeoSite",
            Address => tr("IP или подсеть"),
            GeoIp => "GeoIP",
            Transport => tr("Порты и сеть"),
            Combined => tr("Несколько условий"),
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Exact => "full:",
            Keyword => "keyword:",
            Regexp => "regexp:",
            GeoSite => "geosite:",
            GeoIp => "geoip:",
            _ => "",
        }
    }
}

pub fn names() -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(KINDS.map(|kind| SharedString::from(kind.name())).to_vec()))
}

pub fn help(index: i32) -> RuleHelp {
    let Some(&kind) = KINDS.get(index as usize) else { return RuleHelp::default() };
    let (example, hint) = match kind {
        Suffix => ("example.com, example.org", tr("Подойдут сам домен и все его поддомены. Можно вставить ссылку.")),
        Exact => ("www.example.com", tr("Только указанные имена, без поддоменов.")),
        Keyword => ("video, music", tr("Совпадение в любой части имени домена.")),
        Regexp => (r"^video[0-9]+\.example\.com$", tr("Шаблон для имени домена без пробелов и запятых.")),
        GeoSite => {
            ("google, category-ru", tr("Названия списков доменов из geosite.dat. Префикс geosite: добавится сам."))
        }
        Address => ("192.168.1.0/24, 1.1.1.1, ::1", tr("IPv4, IPv6 и подсети в формате CIDR.")),
        GeoIp => ("ru, private", tr("Метки из geoip.dat. Префикс geoip: добавится сам.")),
        Transport => ("", tr("Укажите порты или выберите только TCP или UDP.")),
        Combined => (
            "example.com, full:api.example.com, geosite:google",
            tr("Внутри поля достаточно одного совпадения. Все заполненные поля должны совпасть одновременно."),
        ),
    };
    RuleHelp { example: example.into(), hint: hint.into(), combined: kind == Combined, transport: kind == Transport }
}

fn entries(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty())
}

fn domain_kind(s: &str) -> Kind {
    match s.split_once(':').map(|(prefix, _)| prefix) {
        None | Some("domain") => Suffix,
        Some("full") => Exact,
        Some("keyword") => Keyword,
        Some("regexp") => Regexp,
        Some("geosite") => GeoSite,
        _ => Combined,
    }
}

// Only simplify when one picker option describes every entry. Mixed
// prefixes, external files and domain + IP conjunctions need the full form.
fn classify(rule: &RouteRule) -> Kind {
    let mut kinds = entries(&rule.domains).map(domain_kind).chain(entries(&rule.ips).map(|s| {
        if s.starts_with("geoip:") {
            GeoIp
        } else if s.starts_with("ext:") {
            Combined
        } else {
            Address
        }
    }));
    let Some(first) = kinds.next() else { return Transport };
    if kinds.all(|kind| kind == first) { first } else { Combined }
}

fn draft_for(rule: &RouteRule, kind: Kind) -> RuleDraft {
    let source = if matches!(kind, Address | GeoIp) { &rule.ips } else { &rule.domains };
    let prefix = if kind == Suffix { "domain:" } else { kind.prefix() };
    let value = if prefix.is_empty() || !source.contains(prefix) {
        source.as_str().into()
    } else {
        entries(source).map(|s| s.strip_prefix(prefix).unwrap_or(s)).collect::<Vec<_>>().join(", ").into()
    };
    RuleDraft {
        kind: kind.index(),
        value,
        ips: if kind == Combined { rule.ips.as_str().into() } else { SharedString::default() },
        action: Action::ALL.iter().position(|a| *a == rule.action).unwrap() as i32,
        ports: rule.ports.as_str().into(),
        network: NETWORKS.iter().position(|n| *n == rule.network).unwrap_or(0) as i32,
    }
}

pub fn new_rule(source: SharedString, value: SharedString) -> RuleDraft {
    let kind = match source.as_str() {
        "geosite" => GeoSite,
        "geoip" => GeoIp,
        _ => Suffix,
    };
    RuleDraft { value, ..draft_for(&RouteRule::default(), kind) }
}

// The combined editor exposes Xray syntax. Carry a typed condition into
// the right field, including the prefix that the single-field form hides.
pub fn change_kind(mut draft: RuleDraft, next: i32) -> RuleDraft {
    let (Some(&from), Some(&to)) = (KINDS.get(draft.kind as usize), KINDS.get(next as usize)) else {
        return draft;
    };
    if to == Combined && from != Combined && from != Transport {
        if let Ok(rule) = parse(&draft) {
            draft.value = rule.domains.into();
            if !rule.ips.is_empty() {
                draft.ips = rule.ips.into();
            }
        }
    } else if from == Combined && to != Combined {
        let rule = RouteRule { domains: draft.value.to_string(), ips: draft.ips.to_string(), ..Default::default() };
        draft.value = draft_for(&rule, to).value;
    }
    draft.kind = next;
    draft
}

pub fn row(index: usize, rule: &RouteRule) -> RuleRow {
    let kind = classify(rule);
    let draft = draft_for(rule, kind);
    let mut title = Vec::new();
    let mut detail = Vec::new();
    if kind != Transport {
        if !draft.value.is_empty() {
            title.push(draft.value.as_str());
        }
        if kind == Combined && !rule.ips.is_empty() {
            title.push(&rule.ips);
        }
        detail.push(kind.name().to_string());
    }
    let network = rule.network.to_uppercase();
    if !rule.ports.is_empty() {
        if kind == Transport {
            title.push(&rule.ports);
            detail.push(tr("Порты").to_string());
        } else {
            detail.push(rule.ports.clone());
        }
    }
    if !network.is_empty() {
        if title.is_empty() {
            title.push(&network);
            detail.push(tr("Сеть").to_string());
        } else {
            detail.push(network);
        }
    }
    if title.is_empty() {
        title.push(tr("Нет условий"));
    }
    if !rule.enabled {
        detail.insert(0, tr("Выключено").to_string());
    }
    let title = title.join(" · ").replace(['\r', '\n'], " ");
    let detail = detail.join(" · ");
    RuleRow {
        position: index as i32,
        enabled: rule.enabled,
        keywords: format!(
            "{} {} {} {} {} {}",
            rule.domains,
            rule.ips,
            rule.ports,
            rule.network,
            detail,
            rule.action.title()
        )
        .to_lowercase()
        .into(),
        title: title.into(),
        detail: detail.into(),
        draft,
    }
}

// Rows keep their profile positions when filtered. Never treat a search
// result's screen index as a profile index.
pub fn filter(rules: ModelRc<RuleRow>, query: SharedString, scope: i32) -> ModelRc<RuleRow> {
    let query = query.trim().to_lowercase();
    if query.is_empty() && scope == 0 {
        return rules;
    }
    let rows = rules.iter().filter(|row| {
        let matches = match scope {
            1..=3 => row.draft.action == scope - 1,
            4 => !row.enabled,
            _ => true,
        };
        matches && query.split_whitespace().all(|word| row.keywords.contains(word))
    });
    ModelRc::new(VecModel::from(rows.collect::<Vec<_>>()))
}

// Keep a long pasted value from pushing the action buttons out of the dialog.
fn short(value: &str) -> String {
    if let Some((at, _)) = value.char_indices().nth(42) { format!("{}…", &value[..at]) } else { value.to_owned() }
}

fn valid_ip(s: &str) -> bool {
    let (address, bits) = s.split_once('/').map_or((s, None), |(a, b)| (a, Some(b)));
    let Ok(ip) = address.parse::<std::net::IpAddr>() else { return false };
    bits.is_none_or(|b| {
        b.bytes().all(|c| c.is_ascii_digit()) && b.parse::<u8>().is_ok_and(|n| n <= if ip.is_ipv4() { 32 } else { 128 })
    })
}

fn valid_tag(s: &str) -> bool {
    let s = s.trim_start_matches('!');
    !s.is_empty() && !s.starts_with('@') && !s.contains([':', '/', '\\'])
}

fn domain(s: &str) -> Result<String, String> {
    let invalid = || trf!("Проверьте домен «{s}».", s = short(s));
    let host = if s.contains("://") {
        url::Url::parse(s).ok().and_then(|u| u.domain().map(str::to_owned)).ok_or_else(invalid)?
    } else {
        s.trim_start_matches("*.").trim_start_matches('.').to_string()
    };
    if host.is_empty() || host.contains([':', '/', '?', '#', '@', '*', '\\']) || host.contains("..") || valid_ip(&host)
    {
        return Err(invalid());
    }
    Ok(host)
}

fn parse_entry(kind: Kind, raw: &str) -> Result<String, String> {
    let prefix = kind.prefix();
    let s = raw.strip_prefix(prefix).unwrap_or(raw);
    match kind {
        Suffix => domain(s.strip_prefix("domain:").unwrap_or(s)),
        Exact => domain(s).map(|host| format!("full:{host}")),
        Address if !valid_ip(s) => Err(trf!("Проверьте IP или подсеть «{s}».", s = short(s))),
        GeoSite | GeoIp if !valid_tag(s) => Err(trf!("Проверьте метку «{s}».", s = short(s))),
        Regexp if regex::Regex::new(s).is_err() => Err(tr("Проверьте регулярное выражение.").into()),
        _ if s.is_empty() => Err(tr("Введите значение условия.").into()),
        _ => Ok(format!("{prefix}{s}")),
    }
}

fn ports(text: &str) -> Result<String, String> {
    let mut result = Vec::new();
    for token in entries(text) {
        let (start, end) = token.split_once('-').unwrap_or((token, token));
        match (start.parse::<u16>(), end.parse::<u16>()) {
            (Ok(a), Ok(b)) if a > 0 && a <= b && !token.contains('+') => result.push(token),
            _ => return Err(tr("Укажите порты от 1 до 65535 или диапазон, например 8000-8100.").into()),
        }
    }
    Ok(result.join(","))
}

pub fn parse(draft: &RuleDraft) -> Result<RouteRule, String> {
    let (Some(&kind), Some(&action), Some(&network)) =
        (KINDS.get(draft.kind as usize), Action::ALL.get(draft.action as usize), NETWORKS.get(draft.network as usize))
    else {
        return Err(tr("Проверьте параметры правила.").into());
    };
    let mut rule = RouteRule { action, network: network.into(), ports: ports(&draft.ports)?, ..RouteRule::default() };
    match kind {
        Transport => {}
        Combined => {
            for value in entries(&draft.value) {
                if !value.starts_with("ext:") {
                    let kind = domain_kind(value);
                    if kind == Combined {
                        return Err(trf!("Проверьте домен «{s}».", s = short(value)));
                    }
                    parse_entry(kind, value)?;
                }
            }
            for ip in entries(&draft.ips) {
                if !valid_ip(ip) && !ip.strip_prefix("geoip:").is_some_and(valid_tag) && !ip.starts_with("ext:") {
                    return Err(trf!("Проверьте IP или подсеть «{s}».", s = short(ip)));
                }
            }
            rule.domains = draft.value.trim().into();
            rule.ips = draft.ips.trim().into();
        }
        _ => {
            let values = entries(&draft.value).map(|v| parse_entry(kind, v)).collect::<Result<Vec<_>, _>>()?;
            if values.is_empty() {
                return Err(tr("Введите значение условия.").into());
            }
            if matches!(kind, Address | GeoIp) {
                rule.ips = values.join(", ");
            } else {
                rule.domains = values.join(", ");
            }
        }
    }
    if entries(&rule.domains).next().is_none()
        && entries(&rule.ips).next().is_none()
        && rule.ports.is_empty()
        && rule.network.is_empty()
    {
        return Err(tr("Задайте хотя бы одно условие.").into());
    }
    Ok(rule)
}

pub fn save(rules: &mut Vec<RouteRule>, index: i32, draft: &RuleDraft, first: bool) -> bool {
    let Ok(mut rule) = parse(draft) else { return false };
    if index == -1 {
        rules.insert(if first { 0 } else { rules.len() }, rule);
        return true;
    }
    let Some(old) = rules.get_mut(index as usize) else { return false };
    // Editing a target shouldn't rewrite a user's lists or undo a disabled rule.
    let previous = draft_for(old, classify(old));
    rule.enabled = old.enabled;
    if (previous.kind, &previous.value, &previous.ips) == (draft.kind, &draft.value, &draft.ips) {
        rule.domains.clone_from(&old.domains);
        rule.ips.clone_from(&old.ips);
    }
    if draft.network == previous.network {
        rule.network.clone_from(&old.network);
    }
    if draft.ports == previous.ports {
        rule.ports.clone_from(&old.ports);
    }
    if rule == *old {
        return false;
    }
    *old = rule;
    true
}

pub fn move_rule(rules: &mut Vec<RouteRule>, from: i32, to: i32) -> bool {
    if from == to || from as usize >= rules.len() || to as usize >= rules.len() {
        return false;
    }
    let rule = rules.remove(from as usize);
    rules.insert(to as usize, rule);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use duoray_core::routing::{BLOCK_TAG, GeoData, RouteProfile, RoutingSettings, Target, user_rules};
    use serde_json::json;

    fn draft(kind: Kind, value: &str) -> RuleDraft {
        RuleDraft { kind: kind.index(), value: value.into(), ..Default::default() }
    }

    #[test]
    fn geo_results_and_combined_fields_keep_the_intended_match_type() {
        for (source, name, kind) in [("geoip", "ru", GeoIp), ("geosite", "google", GeoSite)] {
            let item = new_rule(source.into(), name.into());
            assert_eq!(item.kind, kind.index());
            let combined = change_kind(item.clone(), Combined.index());
            assert_eq!(parse(&combined), parse(&item));
            let restored = change_kind(combined, kind.index());
            assert_eq!(restored.value, name);
            assert_eq!(parse(&restored).unwrap().action, Action::Direct);
        }
    }

    #[test]
    fn typed_conditions_compile_to_the_existing_xray_format() {
        for (kind, input, domains, ips) in [
            (Suffix, "https://www.example.org:443/a?q=1\n*.example.com", "www.example.org, example.com", ""),
            (Exact, "a.test, full:b.test", "full:a.test, full:b.test", ""),
            (Keyword, "foo bar", "keyword:foo, keyword:bar", ""),
            (Regexp, r"^cdn[0-9]+\.test$", r"regexp:^cdn[0-9]+\.test$", ""),
            (GeoSite, "google, geosite:category-ru", "geosite:google, geosite:category-ru", ""),
            (Address, "1.1.1.1 2001:db8::/32", "", "1.1.1.1, 2001:db8::/32"),
            (GeoIp, "geoip:private ru", "", "geoip:private, geoip:ru"),
        ] {
            let rule = parse(&draft(kind, input)).unwrap();
            assert_eq!(rule.domains, domains);
            assert_eq!(rule.ips, ips);
            let restored = row(0, &rule).draft;
            assert_eq!(restored.kind, kind.index());
            assert_eq!(parse(&restored).unwrap(), rule);
        }
    }

    #[test]
    fn invalid_or_empty_drafts_never_change_a_profile() {
        let original = vec![RouteRule { domains: "example.com".into(), ..Default::default() }];
        let mut rules = original.clone();
        let mut invalid = vec![
            draft(Suffix, " , "),
            draft(Exact, "a.test/path"),
            draft(Address, "10.0.0.1/33"),
            draft(Address, "10.0.0.1/+8"),
            draft(Address, "2001:db8::/129"),
            draft(GeoIp, "geoip:"),
            draft(GeoSite, "geoip:ru"),
            draft(Regexp, "["),
            draft(Transport, ""),
            draft(Combined, ""),
            RuleDraft { ips: "192.0.2.0/42".into(), ..draft(Combined, "example.org") },
        ];
        for ports in ["0", "65536", "80-79", "443:443", "443-", "+80", "1-+5"] {
            invalid.push(RuleDraft { ports: ports.into(), ..draft(Transport, "") });
        }
        for item in invalid {
            assert!(parse(&item).is_err(), "{item:?}");
            assert!(!save(&mut rules, 0, &item, false));
            assert!(!save(&mut rules, -1, &item, true));
        }
        assert_eq!(rules, original);
    }

    #[test]
    fn old_mixed_and_disabled_rules_keep_every_field_when_only_the_action_changes() {
        for (domains, ips) in [
            ("example.com, full:api.test\ngeosite:google", "geoip:ru, 10.0.0.0/8"),
            ("domain:video.test\n*.example.com", ""),
            ("ext:custom.dat:news", ""),
            ("", "geoip:ru\ngeoip:private"),
            ("", ""),
        ] {
            let old = RouteRule {
                domains: domains.into(),
                ips: ips.into(),
                ports: "80, 443, 8000-8100".into(),
                network: "tcp".into(),
                action: Action::Block,
                enabled: false,
            };
            let mut rules = vec![old.clone()];
            let mut draft = row(0, &old).draft;
            assert!(!save(&mut rules, 0, &draft, false));
            draft.action = 1;
            assert!(save(&mut rules, 0, &draft, true));
            assert_eq!(rules[0], RouteRule { action: Action::Direct, ..old });
        }
    }

    #[test]
    fn filtered_edits_and_reordering_use_absolute_profile_positions() {
        let mut rules = Vec::new();
        assert!(save(&mut rules, -1, &draft(Suffix, "one.test"), false));
        assert!(save(&mut rules, -1, &draft(Exact, "two.test"), false));
        assert!(save(&mut rules, -1, &draft(Keyword, "first"), true));
        rules[2].enabled = false;
        let model = ModelRc::new(VecModel::from(rules.iter().enumerate().map(|(i, r)| row(i, r)).collect::<Vec<_>>()));
        assert_eq!(filter(model.clone(), "tWo".into(), 2).row_count(), 0);
        let matches = filter(model, "FULL: TWO".into(), 4);
        assert_eq!(matches.row_count(), 1);
        let result = matches.row_data(0).unwrap();
        assert_eq!(result.position, 2);
        assert!(save(&mut rules, result.position, &draft(Exact, "new.test"), false));
        assert!(!rules[2].enabled);
        assert!(move_rule(&mut rules, 2, 0));
        assert!(!move_rule(&mut rules, 0, 3));
        assert!(!move_rule(&mut rules, -1, 0));
        assert_eq!(
            rules.iter().map(|r| r.domains.as_str()).collect::<Vec<_>>(),
            ["full:new.test", "keyword:first", "one.test"]
        );
    }

    #[test]
    fn combined_conditions_stay_in_one_rule_and_transport_can_stand_alone() {
        let combined = RuleDraft {
            ips: "192.0.2.0/24".into(),
            ports: "80, 443 8000-8100".into(),
            network: 1,
            action: 2,
            ..draft(Combined, "example.org, full:api.test")
        };
        let udp = RuleDraft { network: 2, ..draft(Transport, "") };
        let settings = RoutingSettings {
            advanced: true,
            profiles: vec![RouteProfile {
                rules: vec![parse(&combined).unwrap(), parse(&udp).unwrap()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let actual = user_rules(&settings, &GeoData::default(), &Target::Outbound("vpn".into()), &mut vec![]);
        assert_eq!(
            actual[0],
            json!({
                "type": "field", "domain": ["domain:example.org", "full:api.test"],
                "ip": ["192.0.2.0/24"], "port": "80,443,8000-8100", "network": "tcp", "outboundTag": BLOCK_TAG
            })
        );
        assert_eq!(actual[1], json!({ "type":"field", "network":"udp", "outboundTag":"vpn" }));
    }
}
