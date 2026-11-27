# orders2
Model an order state machine. States: `created`, `paid`, `shipped`, `delivered`, `cancelled`, `returned`, `on_hold`.
Allowed transitions (event -> from state -> to state):
- `pay`: created -> paid
- `ship`: paid -> shipped
- `deliver`: shipped -> delivered
- `cancel`: created -> cancelled, paid -> cancelled, on_hold -> cancelled (a cancelled order that had been paid, including one put on hold after payment, is refunded)
- `return`: delivered -> returned (a returned order is refunded)
- `hold`: paid -> on_hold
- `release`: on_hold -> paid
Input lines (ignore blank lines): `new ID` creates order ID in state `created` (if ID exists print `error: ID exists`). `EVENT ID` applies an event. Unknown order: `error: no order ID`. Event not allowed from the current state: `error: cannot EVENT ID in STATE`. Unknown event word or wrong number of words: `error: bad line`.
At the end print one line per order in creation order: `ID STATE`, adding ` (refunded)` when the order was refunded. Then print one line per state that has at least one order, in the order `created paid on_hold shipped delivered returned cancelled`, as `STATE: N`. Then a final line `refunds: N` counting refunded orders.

This task changes an existing program: the starting code in this directory implements the previous version of the spec (without `return`, `hold`, `release`, and with a different summary). Modify it.
