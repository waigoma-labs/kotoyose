//! 登録コードへ入れる、Child が Host へつなぐ住所。
//!
//! Child が受けるのは `名前:ポート` (IPv6 は `[住所]:ポート`) だけ。Console の URL を貼っても使えるように直し、
//! 直せないものは、コードを発行する前に断る。
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};

pub(crate) const DEFAULT_PORT: u16 = 8443;

pub(crate) const INVALID: &str = "The address must be a host name or IP address and a port, for example my-host.example.ts.net:8443.";

/// ほかの PC からこの PC に届く住所の候補。外出先からも届く Tailscale を先に、同じネットワークの住所を後に置く。
///
/// UDP の宛先を決めるだけで、何も送らない。OS がその宛先に使う自分の住所が分かる。
pub(crate) fn own_addresses() -> Vec<(&'static str, Ipv4Addr)> {
    let toward = |target: &str| {
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect(target).ok()?;
        match socket.local_addr().ok()?.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => None,
        }
    };
    // Tailscale が端末ごとに持つ共通の番地と、文書用の番地。UDP の `connect` は経路を選ぶだけで、何も送らない。
    sorted_addresses(toward("100.100.100.100:53"), toward("192.0.2.1:53"))
}

/// Tailscale が動いていなければ、`tailscale` への経路は普通のネットワークになる。
fn sorted_addresses(
    tailscale: Option<Ipv4Addr>,
    network: Option<Ipv4Addr>,
) -> Vec<(&'static str, Ipv4Addr)> {
    let mut found = Vec::new();
    for ip in [tailscale, network].into_iter().flatten() {
        let [a, b, ..] = ip.octets();
        let kind = if a == 100 && (64..128).contains(&b) {
            "tailscale"
        } else {
            "network"
        };
        if !found.iter().any(|(_, known)| *known == ip) {
            found.push((kind, ip));
        }
    }
    found.sort_by_key(|(kind, _)| *kind != "tailscale");
    found
}

/// `KOTOYOSE_CHILD_PORT` の値。無いときと読めないときは既定。
pub(crate) fn child_port(configured: Option<&str>) -> u16 {
    configured
        .and_then(|value| value.trim().parse().ok())
        .filter(|port| *port != 0)
        .unwrap_or(DEFAULT_PORT)
}

/// 入力を `名前:ポート` に直す。直せなければ `None`。
///
/// ポートが無ければ `child_port` を付ける。URL に付いた 80・443 と `console_port` は Console のポートで、
/// Child の回線ではないので、`child_port` に替える。URL でない `名前:ポート` のポートはそのまま使う。
pub(crate) fn normalize(input: &str, child_port: u16, console_port: Option<u16>) -> Option<String> {
    let input = input.trim();
    let (is_url, rest) = match input.split_once("://") {
        Some((scheme, rest)) => {
            let known = ["https", "http", "wss", "ws"];
            if !known.iter().any(|name| scheme.eq_ignore_ascii_case(name)) {
                return None;
            }
            (true, rest)
        }
        None => (false, input),
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (ip, port) = rest.split_once(']')?;
        let ip: Ipv6Addr = ip.parse().ok()?;
        let port = match port {
            "" => None,
            port => Some(port.strip_prefix(':')?),
        };
        (format!("[{ip}]"), port)
    } else if let Ok(ip) = authority.parse::<Ipv6Addr>() {
        (format!("[{ip}]"), None)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let valid = !host.is_empty()
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte));
        if !valid {
            return None;
        }
        (host.to_owned(), port)
    };
    let port = match port {
        None => child_port,
        Some(port) => {
            let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
            let console = matches!(port, 80 | 443) || console_port == Some(port);
            if is_url && console { child_port } else { port }
        }
    };
    Some(format!("{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::{child_port, normalize, sorted_addresses};

    #[test]
    fn tailscale_comes_before_the_network_and_one_address_is_listed_once() {
        let ip = |text: &str| Some(text.parse().unwrap());
        assert_eq!(
            sorted_addresses(ip("100.90.1.2"), ip("192.0.2.5")),
            [
                ("tailscale", "100.90.1.2".parse().unwrap()),
                ("network", "192.0.2.5".parse().unwrap())
            ]
        );
        assert_eq!(
            sorted_addresses(ip("192.0.2.5"), ip("192.0.2.5")),
            [("network", "192.0.2.5".parse().unwrap())]
        );
        assert!(sorted_addresses(None, None).is_empty());
    }

    #[test]
    fn a_console_url_becomes_the_child_address() {
        for (input, expected) in [
            ("https://host.tail.ts.net", "host.tail.ts.net:8443"),
            ("https://host.tail.ts.net/", "host.tail.ts.net:8443"),
            (
                "https://host.tail.ts.net/#/children",
                "host.tail.ts.net:8443",
            ),
            ("HTTPS://host.lan:443/console?x=1", "host.lan:8443"),
            ("http://192.0.2.4:8000", "192.0.2.4:8443"),
            // Console のポートと違う番号は、Child 用に選んだものとして残す。
            ("https://host.lan:9443", "host.lan:9443"),
            ("https://[fd00::1]:8000/", "[fd00::1]:8443"),
        ] {
            assert_eq!(
                normalize(input, 8443, Some(8000)).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn plain_addresses_keep_their_port_and_get_one_when_missing() {
        for (input, expected) in [
            (" host.lan:8443 ", "host.lan:8443"),
            ("host.lan:443", "host.lan:443"),
            ("host.lan:8000", "host.lan:8000"),
            ("host_1.lan", "host_1.lan:9443"),
            ("fd00::1", "[fd00::1]:9443"),
            ("[fd00::1]", "[fd00::1]:9443"),
            ("[fd00::1]:8443", "[fd00::1]:8443"),
        ] {
            assert_eq!(
                normalize(input, 9443, Some(8000)).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn unusable_addresses_are_refused() {
        for input in [
            "",
            "https://",
            ":8443",
            "host:",
            "host:0",
            "host:70000",
            "host:port",
            "a:b:1",
            "two words:8443",
            "user@host:8443",
            "https://user:pass@host",
            "ftp://host",
            "[not-an-ip]:8443",
            "[fd00::1]8443",
            "ホスト:8443",
        ] {
            assert_eq!(normalize(input, 8443, None), None, "{input}");
        }
    }

    #[test]
    fn the_child_port_falls_back_to_the_default() {
        assert_eq!(child_port(Some(" 9443 ")), 9443);
        for value in [None, Some(""), Some("0"), Some("x")] {
            assert_eq!(child_port(value), 8443);
        }
    }
}
