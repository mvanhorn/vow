# orders
Model an order state machine. States: `created`, `paid`, `shipped`, `delivered`, `cancelled`.
Allowed transitions (event -> from state -> to state):
- `pay`: created -> paid
- `ship`: paid -> shipped
- `deliver`: shipped -> delivered
- `cancel`: created -> cancelled, paid -> cancelled (a cancelled paid order is refunded)
Input lines (ignore blank lines): `new ID` creates order ID in state `created` (if ID exists print `error: ID exists`). `EVENT ID` applies an event. Unknown order: `error: no order ID`. Event not allowed from the current state: `error: cannot EVENT ID in STATE`. Unknown event word or wrong number of words: `error: bad line`.
At the end print one line per order in creation order: `ID STATE`, adding ` (refunded)` after `cancelled` when the order was cancelled from paid. Then print a final line `total delivered: N`.
