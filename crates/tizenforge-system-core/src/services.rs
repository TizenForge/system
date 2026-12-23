//! The request to disable and enable services.
use crate::from_owner;
use tizenforge_app::Bundle;
use tizenforge_system_protocol::valid_id;

/// The root worker changes these services.
pub fn change(disable: &[String], enable: &[String]) -> Bundle {
    let mut data = Bundle::default();
    // The TV refuses a launch request with an empty text.
    for (key, ids) in [("disable", disable), ("enable", enable)].into_iter().filter(|(_, ids)| !ids.is_empty()) {
        data.add(key, ids.join("\n"));
    }
    data
}

/// The changes that the owner service asks for, with `true` for a service to enable.
pub fn changes(package: &str, caller: Option<&str>, data: &Bundle) -> Vec<(String, bool)> {
    if !from_owner(package, caller) {
        return Vec::new();
    }
    let read = |key| data.get(key).unwrap_or_default().split('\n').filter(|id| valid_id(id)).map(String::from);
    read("disable").map(|id| (id, false)).chain(read("enable").map(|id| (id, true))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_obeys_only_its_own_package() {
        let data = change(&["io.tf.a".into()], &["io.tf.b".into(), "io.tf.c".into()]);
        let expected = [("io.tf.a", false), ("io.tf.b", true), ("io.tf.c", true)].map(|(id, on)| (id.to_string(), on));
        assert_eq!(changes("io.tf.system", Some("io.tf.system"), &data), expected);
        assert!(changes("io.tf.system", Some("org.other"), &data).is_empty());
        assert!(changes("io.tf.system", None, &data).is_empty());
        assert!(changes("io.tf.system", Some("io.tf.system"), &change(&[], &[])).is_empty());
    }
}
