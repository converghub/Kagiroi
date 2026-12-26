use super::*;

#[test]
fn a_lost_duplicated_extra_or_reordered_outcome_is_refused() {
    let planned = ["a", "b", "c"];
    assert!(gate_outcomes_in_plan_order(&planned, ["a", "b", "c"], true).is_ok());
    // Lost: a complete run without "c", and a gap a run never fills.
    assert_eq!(
        gate_outcomes_in_plan_order(&planned, ["a", "b"], true),
        Err(GATE_RESULT_MISSING_ID)
    );
    assert_eq!(
        gate_outcomes_in_plan_order(&planned, ["a", "c"], false),
        Err(GATE_RESULT_OUT_OF_PLAN_ORDER)
    );
    // Duplicated, at once and later.
    assert_eq!(
        gate_outcomes_in_plan_order(&planned, ["a", "a"], false),
        Err(GATE_RESULT_DUPLICATE_ID)
    );
    assert_eq!(
        gate_outcomes_in_plan_order(&planned, ["a", "b", "c", "b"], true),
        Err(GATE_RESULT_DUPLICATE_ID)
    );
    // Extra: an id the plan does not list.
    assert_eq!(
        gate_outcomes_in_plan_order(&planned, ["a", "z"], false),
        Err(GATE_RESULT_UNKNOWN_ID)
    );
    // Reordered: completion order is not plan order.
    assert_eq!(
        gate_outcomes_in_plan_order(&planned, ["b", "a", "c"], true),
        Err(GATE_RESULT_OUT_OF_PLAN_ORDER)
    );
}

#[test]
fn an_outcome_record_names_its_gate_in_its_own_gate_id() {
    use serde_json::json;
    assert_eq!(outcome_record_gate_id(&json!({"gate_id": "a"})), Ok("a"));
    for record in [
        json!({}),
        json!({"gate_id": null}),
        json!({"gate_id": 7}),
        json!({"gate_id": ""}),
        json!(["a"]),
    ] {
        assert_eq!(
            outcome_record_gate_id(&record),
            Err(GATE_RESULT_ID_MISSING),
            "{record}"
        );
        assert_eq!(
            check_outcome_record(&record, "a"),
            Err(GATE_RESULT_ID_MISSING)
        );
    }
    assert_eq!(check_outcome_record(&json!({"gate_id": "a"}), "a"), Ok(()));
    assert_eq!(
        check_outcome_record(&json!({"gate_id": "b"}), "a"),
        Err(GATE_RESULT_ID_MISMATCH)
    );
}

#[test]
fn a_plan_with_a_repeated_or_empty_gate_id_is_refused_before_any_outcome() {
    assert_eq!(
        gate_outcomes_in_plan_order(&["a", "a"], [], false),
        Err(GATE_PLAN_ID_DUPLICATE_OR_EMPTY)
    );
    assert_eq!(
        gate_outcomes_in_plan_order(&["a", ""], ["a"], false),
        Err(GATE_PLAN_ID_DUPLICATE_OR_EMPTY)
    );
}
