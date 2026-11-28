# 9. Contracts

## 9.1 requires

A `requires` clause states a condition the caller must establish:

```vow
fn isqrt(n: Int) -> Int
    requires n >= 0
    ensures result * result <= n
    ensures (result + 1) * (result + 1) > n
{
    var r = 0
    while (r + 1) * (r + 1) <= n {
        r += 1
    }
    r
}
```

The condition is a `Bool` expression (E0703) over the parameters. A function may have several `requires` clauses; all must hold. Clauses appear after the effects and before the body.

## 9.2 ensures

An `ensures` clause states a condition the function guarantees when it returns normally. Inside it, `result` names the return value and `old(expr)` names the value `expr` had on entry, which is how a clause describes a change to an `inout` parameter:

```vow
fn push_twice(inout xs: [Int], x: Int)
    ensures xs.len() == old(xs.len()) + 2
{
    xs.push(x)
    xs.push(x)
}
```

`result` and `old` with these meanings are allowed only in `ensures` (E0701, E0702). In an `ensures` clause, a parameter name refers to the parameter's value at return. The `old` values are captured on entry after the `requires` clauses hold, so a precondition can guard an `old` expression such as `old(xs[0])`.

## 9.3 Purity

Contract expressions must be pure (E0406): they may call only functions without effects, and may not assign. Evaluating a contract never changes the program's behavior except by failing.

## 9.4 Checking and blame

Contracts are checked at run time in every build mode:

- `requires` clauses are checked on entry, after the arguments are evaluated. A failure panics with `requires failed: <clause>`, where `<clause>` is the clause's source text, and the panic's location is the call site, because the caller broke the contract.
- `ensures` clauses are checked on every normal return, including early `return` and returns through `?`. A failure panics with `ensures failed: <clause>` at the location of the clause, because the function broke its promise.

Clauses are checked in the order written, and checking stops at the first failure.

The compiler may omit a check it proves always holds. It may report, as warning W0005, a clause it proves can never fail for any argument (a tautology such as `ensures true`); the test runner reports vacuous contracts more generally (14.8).

## 9.5 Contracts on interface methods

An interface method may carry contracts. They apply to every implementation: a call through the interface, a bound or a concrete type checks the interface method's `requires` and `ensures` clauses in addition to the implementation's own. An implementation may add `ensures` clauses but not `requires` clauses (E0704), because a caller that only knows the interface cannot see them.

## 9.6 Disabling checks

`vow build --release --unchecked-contracts` removes contract checks from release builds. Development builds, `vow run` and `vow test` always check contracts. Disabling checks never changes behavior on programs whose contracts hold.

## 9.7 Vacuity

A contract that can never fail documents nothing and protects nothing. `vow test --check-contracts` finds such contracts by mutating function bodies and generating inputs (14.8).
