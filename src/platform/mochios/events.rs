// Only unrecognized messages may fall through to ViewKit. A title-bar press
// can expire before the compositor receives the move request. Retrying the
// same message would reuse its serial, even when the diagnostic was lost.
pub(super) fn event_handled<E, L>(
    result: Result<bool, E>,
    report: impl FnOnce(E) -> Result<(), L>,
) -> bool {
    match result {
        Ok(handled) => handled,
        Err(error) => {
            let _ = report(error);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_press_is_consumed_even_if_logging_fails() {
        let mut reports = 0;
        let handled = event_handled(Err("expired press"), |error| {
            assert_eq!(error, "expired press");
            reports += 1;
            Err("logger unavailable")
        });
        assert!(handled);
        assert_eq!(reports, 1);
    }

    #[test]
    fn only_unrecognized_events_fall_through() {
        for handled in [false, true] {
            assert_eq!(
                event_handled(Ok::<_, ()>(handled), |_| -> Result<(), ()> {
                    panic!("successful dispatch must not log an error")
                }),
                handled
            );
        }
    }
}
