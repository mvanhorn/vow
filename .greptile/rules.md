# Review compiler changes

- Trace one accepted program and one rejected neighbor through checking,
  inference and lowering. For a generic call or interface constraint, check
  that the concrete types used by the generated code still match the types
  the checker accepted.
- For branches and early returns, compare the result type and effects on
  every reachable path. Check that evaluating an expression with a side
  effect neither skips it nor runs it twice.
- Distinguish a documented language restriction from a regression. Cite
  the applicable specification and a minimal program with its expected
  diagnostic or observable result. Check conformance coverage independently
  of benchmark scores.
