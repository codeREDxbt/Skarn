#[cfg(test)]
mod cases {
    use super::super::*;

    #[test]
    fn command_set_dedupes_and_matches_exactly() {
        let set = CommandSet::new(["cargo", "cargo", "git"]);
        assert_eq!(set.as_slice(), ["cargo", "git"]);
        assert!(set.contains("cargo"));
        assert!(!set.contains("Cargo"));
        assert!(!set.contains("cargo test"));
    }

    #[test]
    fn run_id_is_unique_and_round_trips() {
        let a = RunId::new();
        let b = RunId::new();
        assert_ne!(a, b);
        let encoded = serde_json::to_string(&a).expect("run id serializes");
        let decoded: RunId = serde_json::from_str(&encoded).expect("run id deserializes");
        assert_eq!(a, decoded);
    }

    #[test]
    fn host_error_maps_into_workflow_error() {
        let err: WorkflowError = HostError::new("no gateway key").into();
        assert_eq!(err, WorkflowError::Host("no gateway key".into()));
    }
}
