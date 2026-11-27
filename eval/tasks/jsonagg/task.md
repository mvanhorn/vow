# jsonagg
Standard input is one JSON document of the form:
`{"orders": [{"id": "a1", "customer": "bob", "status": "paid", "items": [{"sku": "x", "qty": 2, "price": 3.5}]}, ...]}`
Whitespace may appear anywhere JSON allows it. `qty` is a non-negative integer, `price` a non-negative number (integer or decimal). `status` is one of `created`, `paid`, `cancelled`.
Output:
1. For each customer, in ascending order of name: `NAME: N orders, total T` where N counts all of that customer's orders (any status) and T is the sum of qty*price over items of orders whose status is not `cancelled`, printed with exactly 2 digits after the decimal point (round half away from zero is fine; inputs never land exactly on a half cent).
2. A final line `top sku: SKU (Q)` where Q is the largest total quantity of one sku over non-cancelled orders; ties go to the alphabetically smallest sku. If no non-cancelled order has any item, print `top sku: none`.
If the input is not valid JSON, or does not have the shape above (missing field, wrong type), print only `error: invalid input`.
