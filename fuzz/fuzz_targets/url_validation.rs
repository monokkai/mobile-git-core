#![no_main]

use gitcore_engine::{RemoteUrl, Transport, TransportPolicy};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &str| {
    let policies = [
        TransportPolicy::default(),
        TransportPolicy::with_local_file_transport(),
    ];
    for policy in policies {
        if let Ok(url) = RemoteUrl::parse(input, policy) {
            assert_eq!(RemoteUrl::parse(url.as_str(), policy).as_ref(), Ok(&url));
            assert!(
                !url
                    .as_str()
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control())
            );
            if policy == TransportPolicy::default() {
                assert_ne!(url.transport(), Transport::LocalFile);
            }
        }
    }
});
