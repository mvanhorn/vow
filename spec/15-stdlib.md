# 15. Standard library contract

## 15.1 Scope and conventions

This chapter is the contract every Vow 1.0 standard library must meet: which modules exist, what they must provide, which effects each function has, and the guarantees agents may rely on. It lists required items, not every item; an implementation may add functions to a module, and the reference library's full interface is printed by `vow api std.<module>`.

Conventions that hold across the library:

- Every function declares its effects exactly. A function listed below without effects is pure.
- Fallible operations return `Result[T, E]` with a module error type implementing `Error` (7.7). Error types are enums whose variants name the failure: `FsError.NotFound(path)`, not a string. Each error type has a `kind()` method returning a shared `ErrorKind` enum (`NotFound`, `PermissionDenied`, `AlreadyExists`, `InvalidInput`, `TimedOut`, `ConnectionRefused`, `Interrupted`, `Cancelled`, `Other`).
- Absence is `T?`, never a sentinel value: `find` returns `Int?`, not `-1`.
- Methods that change their receiver take `inout self` and have a non-mutating counterpart that returns a new value where both make sense: `sort` and `sorted`, `reverse` and `reversed`.
- Names follow the forms agents reach for first: `len`, `push`, `get`, `contains`, `split`, `join`, `to_str`, `parse_int`.
- Every effectful operation is one of its effect's handler operations (8.8) or is written in terms of them, so fakes (14.5) cover the whole library.
- Paths are `Str` values that use `/` as separator on every OS; Windows paths with `\` are accepted on input (15.10).

## 15.2 Prelude types

The prelude (6.10) types have these methods at minimum.

Integer types: `abs`, `pow`, `min`, `max`, `clamp`, `sign`, `to_str`, `to_float`, conversions (2.2), `wrapping_*`, `checked_*`, `saturating_*` (4.4), `count_ones`, `leading_zeros`, `trailing_zeros`, `is_even`, `is_odd`, and the constants `Int.MIN`, `Int.MAX` and so on for each type. `Str.parse_int` and friends are on `Str`.

Float types: `abs`, `sqrt`, `pow`, `powi`, `exp`, `ln`, `log10`, `log2`, `sin`, `cos`, `tan`, `atan2`, `floor`, `ceil`, `round`, `trunc`, `min`, `max`, `clamp`, `is_nan`, `is_finite`, `fixed(digits) -> Str`, `to_int`, `try_to_int`, and constants `Float.PI`, `Float.E`, `Float.INFINITY`, `Float.NAN`, `Float.EPSILON`.

`Str`: `len`, `char_count`, `is_empty`, `contains`, `starts_with`, `ends_with`, `find`, `rfind`, `split`, `split_once`, `lines`, `words`, `chars`, `bytes`, `char_at`, `trim`, `trim_start`, `trim_end`, `strip_prefix`, `strip_suffix`, `to_upper`, `to_lower`, `replace`, `replace_first`, `repeat`, `pad_left`, `pad_right`, `parse_int`, `parse_float`, `parse_bool`, `to_str`, `is_digit`, `is_alpha`, `is_alnum`, `is_space`, `is_upper`, `is_lower`, `compare_ignore_case`, `Str.from_bytes(bytes) -> Result[Str, Utf8Error]`, and `join` on `[Str]`. Case mapping and the `is_*` predicates follow Unicode. `parse_int`, `parse_float` and `parse_bool` return `T?`, accepting the literal syntax of chapter 1 with an optional leading `-` and no surrounding whitespace. `lines()` splits on `\n`, removes a trailing `\r` from each line, and yields no final empty line for text that ends with a newline.

`StrBuilder`: `StrBuilder.new()`, `StrBuilder.with_capacity(bytes)`, `push(value)` (appends the printed form of any `Show` value through its `write_to`, as it appears inside another value, so a `Str` is quoted), `push_str(s: Str)` (appends the text raw), `len`, `finish(self) -> Str`. Appends take amortized constant time per byte appended, and `finish` hands over the buffer without copying it (3.11).

`[T]`: `len`, `is_empty`, `push`, `pop`, `insert`, `remove_at`, `clear`, `truncate`, `append`, `extend`, `reverse`, `reversed`, `get`, `first`, `last`, `contains`, `index_of`, `map`, `filter`, `filter_map`, `flat_map`, `fold`, `each`, `any`, `all`, `find`, `position`, `count`, `enumerate`, `zip`, `take`, `skip`, `windows`, `chunks`, `group_by`, `partition`, `dedup`, `sort`, `sorted`, `sort_by`, `sorted_by`, `sort_by_key`, `sorted_by_key`, `min`, `max`, `min_by_key`, `max_by_key`, `sum`, `product`, `join`, `to_set`, `iter`, `binary_search`, `swap`, `fill`, `List.repeat(value, n)`. Sorting is stable.

`Map[K, V]`: `len`, `is_empty`, `get`, `get_or`, `contains`, `insert`, `remove`, `update(key, default, f)` (sets the key to `f` of its current value, or of `default` when missing), `keys`, `values`, `entries`, `clear`, `map_values`, `filter`, `merge`, `iter`. Iteration is in insertion order (2.9).

`Set[T]`: `len`, `is_empty`, `add`, `remove`, `contains`, `union`, `intersection`, `difference`, `symmetric_difference`, `is_subset`, `is_superset`, `filter`, `map`, `sorted`, `to_list`, `iter`, `Set.of(list)`, `Set[T].new()`. Iteration is in insertion order. `union`, `intersection` and the other set operations keep the receiver's order, followed by the argument's new elements in its order.

`T?`: `is_some`, `is_none`, `unwrap`, `expect`, `or`, `or_else`, `map`, `and_then`, `filter`, `ok_or`, `ok_or_else`, `zip`, `take` (on `inout self`).

`Result[T, E]`: `is_ok`, `is_err`, `ok`, `err`, `unwrap`, `unwrap_err`, `expect`, `or`, `or_else`, `map`, `map_err`, `and_then`.

## 15.3 collections

`Deque[T]` (double-ended queue: `push_front`, `push_back`, `pop_front`, `pop_back`, `front`, `back`), `Heap[T: Ord]` (min-heap: `push`, `pop`, `peek`, `len`, `from_list`, `to_sorted_list`; `Heap.max()` makes a max-heap), `SortedMap[K: Ord, V]` and `SortedSet[T: Ord]` (ordered by key, with `range(lo..hi)`, `first`, `last`), `Counter[T]` (counts with `most_common(n)`), and `BitSet`. All are pure.

## 15.4 str

Unicode text beyond the prelude methods: `graphemes(s)` (extended grapheme clusters), `normalize(s, form)` (NFC, NFD, NFKC, NFKD), `width(s)` (terminal columns), and byte-level helpers `encode_utf16`, `decode_utf16`. Pure.

## 15.5 fmt

Formatting without format strings: `fixed(x, digits)`, `sci(x, digits)`, `hex(n)`, `bin(n)`, `oct(n)` (lowercase digits, no prefix), `pad_left(s, width, fill)`, `pad_right`, `center`, `thousands(n)` (`1,234,567`), `bytes_human(n)` (`1.5 MiB`), `duration_human(d)`, and `table(rows: [[Str]]) -> Str` for aligned text tables. Pure.

## 15.6 json

`json.parse(text) -> Result[Json, JsonError]`, `json.stringify(value) -> Str`, `json.pretty(value) -> Str`, `stringify` writes compact JSON with no whitespace; `pretty` indents by two spaces. `Json` is an enum `Null | Bool(Bool) | Number(Float) | Int(Int) | Str(Str) | Array([Json]) | Object(Map[Str, Json])` with accessors `get(key)`, `at(index)`, `as_str()`, `as_int()`, `as_float()`, `as_bool()`, `as_array()`, `as_object()`. Integers without a fraction or exponent parse as `Int` when they fit.

Typed conversion: `json.decode[T](text) -> Result[T, JsonError]` and `json.encode[T](value) -> Str` for any `T` whose fields are themselves convertible (structs map to objects by field name, enums to `{"Variant": [fields]}`, unit variants to `"Variant"`, options to the value or `null`). Errors name the JSON path (`$.items[3].price`). Object key order is preserved on parse and stringify. Pure.

## 15.7 regex

`regex.compile(pattern) -> Result[Regex, RegexError]` with `is_match`, `find`, `find_all`, `captures`, `named`, `replace`, `replace_all`, `split`. The syntax is RE2's. Matching takes time linear in the input length for every pattern; backreferences and lookaround are not supported and are rejected by `compile`. Pure.

## 15.8 time

`Duration` (with `time.ms(n)`, `time.seconds(n)`, `time.minutes(n)`, `time.hours(n)`, arithmetic, comparison, `as_ms()` and `as_seconds()`), `Instant` (monotonic), `DateTime` (an instant in UTC with nanosecond precision), `Date`, `TimeOfDay`, and `Zone`.

| Function | Effect |
| --- | --- |
| `time.now() -> DateTime`, `time.instant() -> Instant` | `clock` |
| `time.sleep(d)` | `clock` |
| `time.zone(name) -> Result[Zone, TimeError]` | none: the time zone database is bundled |
| `time.local_zone() -> Zone` | `env` |
| `DateTime.parse_rfc3339(s)`, `to_rfc3339()`, `format(pattern)`, `in_zone(z)`, `add`, `sub`, `date()`, `weekday()` | none |

`format` patterns use the strftime directives `%Y %m %d %H %M %S %f %z %Z %a %b %j %%`; any other `%` directive is an error value, not a panic.

Time zone rules come from the IANA database shipped with the toolchain, so conversions give the same answer on every OS.

## 15.9 fs

Operations of the `fs` effect: `read(path) -> Result[Str, FsError]`, `read_bytes`, `write(path, text)`, `write_bytes`, `append`, `exists`, `metadata` (size, kind, modified time, permissions), `list_dir` (entry names, sorted by bytes), `walk(dir)` (recursive, sorted), `create_dir`, `create_dir_all`, `remove`, `remove_dir_all`, `rename`, `copy`, `open(path, mode) -> Result[File, FsError]` with a sendable `File` handle (`read_line`, `read_chunk`, `write`, `flush`, `close`), `temp_dir()`, `watch(path)` returning a `Receiver[FsEvent]` (13.4). `write` creates parent directories only through `create_dir_all`; it never creates them implicitly.

## 15.10 path

Pure path manipulation on `Str`: `join`, `parent`, `file_name`, `stem`, `extension` (these four return `Str?`), `with_extension`, `normalize` (removes `.` and resolves `..` lexically), `is_absolute`, `relative_to`, `components`. Paths use `/`; on Windows, `\` and drive letters are accepted on input and `/` is produced on output.

## 15.11 proc

Operations of the `proc` effect: `proc.run(cmd, args) -> Result[Output, ProcError]` (waits; `Output` has `status`, `stdout`, `stderr`), `proc.spawn(cmd, args, options) -> Result[Child, ProcError]` with a sendable `Child` handle (`wait`, `kill`, `stdin`, `stdout`, `stderr`), `proc.exit(code) -> Never`, `proc.pid()`, and signal handling with `proc.on_interrupt() -> Receiver[()]`. Arguments are passed as a list, never through a shell. `proc.exit` flushes standard output and error and does not release handles (3.9).

## 15.12 env

Operations of the `env` effect: `env.args() -> [Str]` (the arguments after the program name), `env.program() -> Str`, `env.var(name) -> Str?`, `env.vars() -> Map[Str, Str]`, `env.set_var`, `env.remove_var`, `env.current_dir()`, `env.set_current_dir`, `env.home_dir() -> Str?`, `env.os() -> Str` (`"linux"`, `"macos"` or `"windows"`), `env.arch()`.

## 15.13 net

Operations of the `net` effect: `net.resolve(host) -> Result[[IpAddr], NetError]`, `net.connect(addr) -> Result[TcpStream, NetError]`, `net.listen(addr) -> Result[TcpListener, NetError]` (`accept`, `local_addr`), `net.udp_bind(addr) -> Result[UdpSocket, NetError]` (`send_to`, `recv_from`), and timeouts on every blocking call. `TcpStream` is a sendable handle with `read`, `read_line`, `write`, `shutdown`, `close`. Blocking network calls are park points (13.9) and respond to cancellation (13.6).

## 15.14 http

An HTTP/1.1 client and server with HTTP/2 negotiated over TLS. Client: `http.get(url)`, `http.post(url, body)`, and `http.request(Request) -> Result[Response, HttpError]`, with headers, query parameters, JSON bodies through `json.encode`, redirects (limit 10, configurable), timeouts and connection reuse. Server: `http.serve(addr, handler: fn(Request) -> Response uses *) uses net, task` runs each request in its own task inside a scope, and `http.Router` matches method and path patterns (`/users/{id}`). All client and server functions have effect `net`; the server also `task`.

## 15.15 tls

TLS 1.2 and 1.3 client and server streams over `TcpStream`, through the platform layer's `rustls`, with certificate verification against the operating system's roots by default, custom roots, and server certificates from PEM. Effect `net`.

## 15.16 hash

`sha256`, `sha512`, `sha1`, `md5`, `blake3`, `crc32` and `fnv1a` over `Str` and `[Byte]`, returning digest values with `hex()` and `bytes()`; incremental `Hasher` values; `hmac_sha256`; and encodings `base64_encode`, `base64_decode`, `hex_encode` and `hex_decode`. `sha1` and `md5` are documented as unsuitable for security. Pure.

## 15.17 cli

Declarative command-line parsing: `cli.Command.new(name)` with `flag`, `option`, `positional`, `subcommand` and help text, `parse(args) -> Result[Matches, CliError]`, generated `--help` and `--version` output, and errors that name the bad argument. Pure; programs pass `env.args()`.

## 15.18 log

Leveled logging (`debug`, `info`, `warn`, `error`) with key-value fields, written to standard error as text or JSON lines, with the level from the `VOW_LOG` environment variable read once by `log.init()`. Logging functions have effect `io`; `log.init` also `env`.

## 15.19 rand

`rand.int(lo..hi)`, `rand.float()`, `rand.bool()`, `rand.choice(xs)`, `rand.shuffle(inout xs)`, `rand.bytes(n)`, with effect `rand`. `rand.Rng.seeded(n)` is a pure, deterministic generator for programs that need reproducible sequences; it has methods with the same names and takes `inout self`. `rand.secure_bytes(n)` reads the operating system's cryptographic generator.

## 15.20 math

`gcd`, `lcm`, `isqrt`, integer `pow_mod`, `BigInt` (arbitrary precision with the operator interfaces), `Decimal` (base-10 fixed-point for money), and statistics over `[Float]` (`mean`, `median`, `stddev`, `percentile`). Pure.

## 15.21 io

Operations of the `io` effect: `io.read_line() -> Str?`, `io.read_all()`, `io.read_lines()`, `io.read_bytes()`, `io.write_bytes(bytes: [Byte])` (exact bytes on stdout, no newline), `io.write(s)` (no newline), `io.write_err(s)`, `io.flush()`, `io.is_terminal() -> Bool`. `read_lines` follows `Str.lines()` (15.2). Standard output is line-buffered when it is a terminal and block-buffered otherwise, and is flushed at exit (6.9, 10.5).

## 15.22 task and testing

`task` is specified in chapter 13: `scope`, `Scope.spawn`, `Task`, `channel`, `Sender`, `Receiver`, and `cancelled()`, which has no effect. `testing` is specified in chapter 14: the fakes, `FakeFs` and the other fake types, `assume`, `Gen` and `Arbitrary` helpers.

## 15.23 Module list

The standard modules are `collections`, `str`, `fmt`, `json`, `regex`, `time`, `fs`, `path`, `proc`, `env`, `net`, `http`, `tls`, `hash`, `cli`, `log`, `rand`, `math`, `io`, `task`, `testing` and `ffi` (chapter 18). Their names are reserved as first import segments (11.3). New modules in later versions take names that are not valid package local names in existing manifests, or are introduced with a language version gate (`vow` in the manifest).
