; Called only for a plain local accumulator and an unboxed List[Int].
; Failure leaves the scalar loop responsible for the precise first trap.
define i8 @vow_try_list_sum(ptr %list, i64 %lo, i64 %hi, ptr %acc) {
entry:
  %zero_start = icmp eq i64 %lo, 0
  %positive = icmp sgt i64 %hi, 0
  %prefix = and i1 %zero_start, %positive
  %present = icmp ne ptr %list, null
  %eligible = and i1 %prefix, %present
  br i1 %eligible, label %check, label %fallback
check:
  %length_ptr = getelementptr {i32, i32, ptr, i64, i64, ptr}, ptr %list, i32 0, i32 3
  %length = load i64, ptr %length_ptr
  %within = icmp ule i64 %hi, %length
  %initial = load i64, ptr %acc
  %zero_acc = icmp eq i64 %initial, 0
  %safe_read = and i1 %within, %zero_acc
  br i1 %safe_read, label %prepare, label %fallback
prepare:
  %data_ptr = getelementptr {i32, i32, ptr, i64, i64, ptr}, ptr %list, i32 0, i32 5
  %data = load ptr, ptr %data_ptr
  br label %loop
loop:
  %i = phi i64 [0, %prepare], [%next, %loop]
  %sum = phi i64 [0, %prepare], [%added, %loop]
  %mask = phi i64 [0, %prepare], [%combined, %loop]
  %address = getelementptr i64, ptr %data, i64 %i
  %value = load i64, ptr %address
  %sign = ashr i64 %value, 63
  %flipped = xor i64 %value, %sign
  %magnitude = sub i64 %flipped, %sign
  %combined = or i64 %mask, %magnitude
  %added = add i64 %sum, %value
  %next = add nuw i64 %i, 1
  %done = icmp eq i64 %next, %hi
  br i1 %done, label %verify, label %loop
verify:
  ; OR bounds every magnitude. If hi * combined <= MAX all prefix sums fit.
  %limit = udiv i64 9223372036854775807, %hi
  %fits = icmp ule i64 %combined, %limit
  br i1 %fits, label %commit, label %fallback
commit:
  store i64 %added, ptr %acc
  ret i8 1
fallback:
  ret i8 0
}
