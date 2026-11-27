# lru
Simulate a least-recently-used cache. The first line is `capacity N` (N >= 1). Each following non-blank line is one of:
- `put KEY VALUE`: store VALUE under KEY (both are strings without spaces). Storing an existing key updates its value and makes it most recently used. If storing a new key would exceed the capacity, first evict the least recently used key and print `evict KEY`.
- `get KEY`: print the value, or `miss` if absent. A successful get makes the key most recently used.
- `del KEY`: remove the key if present; print `deleted KEY` or `miss`.
- `dump`: print the keys from most to least recently used, separated by single spaces (print an empty line if the cache is empty).
Any other line prints `error: bad command`.
