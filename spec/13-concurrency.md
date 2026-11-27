# 13. Concurrency

## 13.1 Model

Concurrency in Vow is structured: every task belongs to a scope, a scope does not end until all of its tasks have ended, and a scope never outlives the code that opened it. Tasks share no mutable state; they communicate by sending values over channels, and every value that crosses from one task to another is a copy or a move (3.1). A data race is therefore impossible in a Vow program.

Code in tasks is ordinary blocking code. There is no `async`, no `await`, and no distinction between functions that may block and functions that may not.

```vow
import task

fn sum(lo: Int, hi: Int) -> Int {
    var s = 0
    for i in lo..hi {
        s += i
    }
    s
}

fn main() uses io, task {
    let total = task.scope(fn(s) {
        let a = s.spawn(fn() => sum(0, 500))
        let b = s.spawn(fn() => sum(500, 1000))
        a.join() + b.join()
    })
    print(total)
}
// prints: 499500
```

## 13.2 Scopes and spawn

`task.scope(body)` calls `body` with a `Scope` value and returns what `body` returns, after every task spawned in the scope has ended. Its signature is `fn scope[T](body: fn(Scope) -> T uses *) -> T uses task`.

`s.spawn(f)` starts a new task running `f` and returns a `Task[T]`, where `T` is `f`'s return type. Spawning is the `task` effect (8.1), and the new task's effects are those of `f`, so the enclosing function must declare them too. `f` must be sendable (3.8, E0901): the closure and everything it captures are copied into the new task.

A `Scope` can be used only inside the call of `body` that received it. Returning it, storing it in a value that outlives the call, or sending it to another task is rejected (E0903). A task may open nested scopes of its own.

A task spawned in a scope may outlive the statement that spawned it but not the scope: when `body` returns, the scope waits for every remaining task. When `body` panics, the scope cancels its remaining tasks (13.6), waits for them, and then continues the panic.

## 13.3 Joining tasks

`t.join()` waits for task `t` to end and returns its result. Joining a task twice returns the same result again (the result is copied). `t.is_done()` reports whether the task has ended without waiting.

A task's result is copied or moved to the joining task; `T` must be sendable (E0901).

## 13.4 Channels

`channel[T](capacity)` creates a channel and returns its two endpoints, `(Sender[T], Receiver[T])`. `T` must be sendable (E0901). A capacity of 0 makes a rendezvous channel, on which each send waits for a matching receive.

| Operation | Behavior |
| --- | --- |
| `tx.send(v) -> Bool` | waits until there is room, then enqueues `v` and returns `true`; returns `false` without sending when every receiver is gone or the channel is closed. `@discardable`. |
| `rx.recv() -> T?` | waits for a value; returns `None` when the channel is closed and empty |
| `tx.try_send(v) -> Bool`, `rx.try_recv() -> T?` | do not wait |
| `tx.close()` | closes the channel; values already sent can still be received |
| `for v in rx` | receives until the channel is closed and empty |

Endpoints are sendable handles (3.7): copying a `Sender` gives another sender on the same channel, and copying a `Receiver` gives another receiver that competes for the same values. A channel closes automatically when its last sender is gone.

Values arrive in the order they were sent by one sender. Each value is received exactly once.

Channel operations are not effects (8.1). A send copies or moves the value into the channel; the sender's later changes to its own variable are never seen by the receiver.

## 13.5 select

`select` waits on several channel operations and runs the arm of the first that is ready:

```vow
select {
    recv(jobs) -> job => run(job),
    recv(quit) -> _ => return,
    send(results, last) => sent += 1,
    after(time.seconds(1)) => print("idle"),
}
```

| Arm | Ready when |
| --- | --- |
| `recv(rx) -> pattern => body` | a value is available, or the channel is closed and empty; the pattern matches the `T?` received |
| `send(tx, value) => body` | there is room; `value` is evaluated once on entry |
| `after(duration) => body` | the duration has passed (`clock` effect) |
| `default => body` | immediately, when no other arm is ready |

When several arms are ready, one is chosen uniformly at random (by the seeded scheduler under simulation, 14.7). A `select` with no arms, or with two `default` arms, is rejected (E0902). All arm bodies have the same type, which is the type of the `select`.

## 13.6 Cancellation

`t.cancel()` asks task `t` to stop, and a scope cancels its remaining tasks when its body or one of its tasks panics. Cancellation is cooperative: it takes effect at the next park point (13.9) of the cancelled task, where the waiting operation returns immediately:

- `recv` and `try_recv` return `None`; `send` returns `false`;
- `join` keeps waiting, because the joined task ends on its own or is cancelled with the same scope;
- sleeping and `after` return early;
- network and file operations return `Err` with the error kind `Cancelled`.

`task.cancelled()` returns whether the current task has been cancelled, for loops that do not park. A cancelled task that ignores cancellation runs to completion; its scope still waits for it.

Cancellation propagates down: cancelling a task cancels the scopes it has open and their tasks.

## 13.7 Panics in tasks

A panic in a task ends that task. Its scope then cancels every other task in the scope, waits for them to end, and panics in the task that opened the scope with the same message. The report (10.5) shows the panicking task's frames, then `in task spawned at <file>:<line>:<column>`, then the frames of the parent. Without a surrounding test (14.3), the panic ends the program with exit code 101 once it reaches the outermost task.

When several tasks of a scope panic, the first panic to be observed is reported.

## 13.8 Sending values

Values cross between tasks in exactly three places: the closure passed to `spawn` and its captures, values sent over channels, and task results returned through `join`. Each requires `Send` (3.8, 7.7) and is rejected otherwise (E0901), naming the captured variable or field that is not sendable.

A value sent is copied unless the sender does not use it again, in which case it is moved. The two are indistinguishable to the program (3.10). A move never copies the value's elements (3.11); marking its cells shared (3.10, 3.12) is the only work that grows with its size, and a copy marks them the same way.

## 13.9 Park points and scheduling

A park point is an operation at which a task may wait: channel operations, `join`, `select`, sleeping, network operations, and the end of a scope. At a park point the runtime may switch to another task.

Tasks run on a pool of operating-system threads and may run in parallel. File operations, process operations and `ffi` calls may block an operating-system thread; the runtime keeps other tasks running while they do. The scheduler makes no fairness guarantee beyond this: a task that is ready to run is eventually run.

## 13.10 Deadlock

When every task of the program is parked on a channel operation, `join`, a scope end or `select`, and no timer, network operation or blocking call is pending that could wake one, the program panics with `deadlock: every task is blocked`. The report names, for each task, the operation it is parked on.
