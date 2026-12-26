//! The tour's site in a Caddy that serves other sites too.
//!
//! `server.sh` gives that Caddy its *running* configuration back with one more
//! route. Where the configuration came from (a file, another file, labels, the
//! API) does not matter, and nothing else in it changes.

use serde_json::{json, Value};

/// What only the tour's route has: the address of its container.
const UPSTREAM: &str = "potion-tour:8080";
/// The server's name, where no other one listens on port 443.
const SERVER: &str = "potion-tour";

/// Reads the running configuration and, after it, the tour's site as Caddy
/// adapts it; without a site the tour is taken out. Gives the new
/// configuration, or nothing when the running one is right already.
pub fn front(input: &str) -> Result<Option<String>, String> {
    let mut documents = serde_json::Deserializer::from_str(input).into_iter::<Value>();
    let mut next = || documents.next().transpose().map_err(|e| format!("not a configuration: {e}"));
    let running = next()?.ok_or("no running configuration")?;
    let route = match next()? {
        None => None,
        Some(site) => Some(tour_route(&site).ok_or("the tour's site has no route")?),
    };
    let new = with_route(running.clone(), route)?;
    Ok((new != running).then(|| new.to_string()))
}

fn is_tour(route: &Value) -> bool {
    match route {
        Value::Object(o) => o.get("dial").is_some_and(|d| d == UPSTREAM) || o.values().any(is_tour),
        Value::Array(a) => a.iter().any(is_tour),
        _ => false,
    }
}

fn tour_route(site: &Value) -> Option<Value> {
    let servers = site.pointer("/apps/http/servers")?.as_object()?;
    servers.values().filter_map(|s| s["routes"].as_array()).flatten().find(|r| is_tour(r)).cloned()
}

fn on_https(server: &Value) -> bool {
    server["listen"].as_array().is_some_and(|l| l.iter().any(|a| a.as_str().is_some_and(|a| a.ends_with(":443"))))
}

fn with_route(mut config: Value, route: Option<Value>) -> Result<Value, String> {
    if let Some(servers) = config.pointer_mut("/apps/http/servers").and_then(Value::as_object_mut) {
        for server in servers.values_mut() {
            let Some(routes) = server.get_mut("routes").and_then(Value::as_array_mut) else { continue };
            // (Loading a configuration ends the other sites' WebSockets, so a
            // route that is right stays where it is.)
            if route.is_some() && routes.iter().filter(|r| is_tour(r)).eq(route.iter()) {
                return Ok(config);
            }
            routes.retain(|r| !is_tour(r));
        }
        if servers.get(SERVER).is_some_and(|s| s["routes"].as_array().is_some_and(Vec::is_empty)) {
            servers.remove(SERVER);
        }
    }
    let Some(route) = route else { return Ok(config) };

    // (A Caddy without a configuration says `null`.)
    let mut at = &mut config;
    for key in ["apps", "http", "servers"] {
        if at.is_null() {
            *at = json!({});
        }
        at = at.as_object_mut().ok_or("not a configuration of Caddy")?.entry(key).or_insert(Value::Null);
    }
    if at.is_null() {
        *at = json!({});
    }
    let servers = at.as_object_mut().ok_or("not a configuration of Caddy")?;
    match servers.values_mut().find(|s| on_https(s)) {
        None => {
            servers.insert(SERVER.into(), json!({"listen": [":443"], "routes": [route]}));
        }
        Some(server) => {
            let server = server.as_object_mut().ok_or("not a configuration of Caddy")?;
            // First, as a route for every host may be there. It is only for
            // the tour's domain.
            match server.entry("routes").or_insert(Value::Null) {
                Value::Array(routes) => routes.insert(0, route),
                routes => *routes = json!([route]),
            }
            // With policies for some names only, the others get no HTTPS.
            if let Some(Value::Array(policies)) = server.get_mut("tls_connection_policies") {
                if !policies.is_empty() && policies.iter().all(|p| p.get("match").is_some()) {
                    policies.push(json!({}));
                }
            }
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(host: &str, upstream: &str) -> Value {
        json!({"match": [{"host": [host]}], "handle": [{"handler": "subroute", "routes": [
            {"handle": [{"handler": "reverse_proxy", "upstreams": [{"dial": upstream}]}]}]}], "terminal": true})
    }

    fn config(routes: &[Value]) -> Value {
        json!({"admin": {"listen": "localhost:2019"}, "apps": {
            "http": {"servers": {
                "plain": {"listen": [":80"], "routes": [route("old.example", "old:80")]},
                "srv0": {"listen": [":443"], "routes": routes}}},
            "tls": {"automation": {"policies": [{"issuers": [{"module": "internal"}]}]}}}})
    }

    fn site(host: &str) -> Value {
        json!({"apps": {"http": {"servers": {"srv0": {"listen": [":443"], "routes": [route(host, UPSTREAM)]}}}}})
    }

    fn run(running: &Value, site: Option<&Value>) -> Option<Value> {
        let input = format!("{running}\n{}", site.map(Value::to_string).unwrap_or_default());
        front(&input).unwrap().map(|new| serde_json::from_str(&new).unwrap())
    }

    #[test]
    fn only_the_tours_route_changes() {
        let (game, tour) = (route("game.example", "game:2567"), route("tour.example", UPSTREAM));
        let before = config(&[game.clone()]);
        let with = run(&before, Some(&site("tour.example"))).unwrap();
        assert_eq!(with, config(&[tour.clone(), game.clone()]));
        // Again: nothing to load, wherever the route is.
        assert_eq!(run(&with, Some(&site("tour.example"))), None);
        assert_eq!(run(&config(&[game.clone(), tour]), Some(&site("tour.example"))), None);
        // Another domain takes the place of the old one.
        assert_eq!(run(&with, Some(&site("t.example"))).unwrap(), config(&[route("t.example", UPSTREAM), game]));
        assert_eq!(run(&with, None).unwrap(), before);
        assert_eq!(run(&before, None), None);
    }

    #[test]
    fn a_server_of_its_own_where_nobody_has_https() {
        for before in [json!(null), json!({"apps": {"http": {"servers": {"srv0": {"listen": [":80"], "routes": []}}}}})] {
            let with = run(&before, Some(&site("tour.example"))).unwrap();
            assert_eq!(with["apps"]["http"]["servers"][SERVER]["listen"], json!([":443"]));
            assert_eq!(run(&with, Some(&site("tour.example"))), None);
            let without = run(&with, None).unwrap();
            assert_eq!(without["apps"]["http"]["servers"].get(SERVER), None);
            assert_eq!(without["apps"]["http"]["servers"].get("srv0"), before.pointer("/apps/http/servers/srv0"));
        }
    }

    #[test]
    fn policies_for_some_names_only() {
        let mut before = config(&[]);
        before["apps"]["http"]["servers"]["srv0"]["tls_connection_policies"] = json!([{"match": {"sni": ["game.example"]}}]);
        let with = run(&before, Some(&site("tour.example"))).unwrap();
        assert_eq!(with["apps"]["http"]["servers"]["srv0"]["tls_connection_policies"], json!([{"match": {"sni": ["game.example"]}}, {}]));
    }

    #[test]
    fn what_is_no_configuration() {
        assert!(front("").is_err());
        assert!(front("<html>").is_err());
        assert!(front("[1]\n{}").is_err());
    }
}
