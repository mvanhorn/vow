; Called only for a plain local accumulator and an unboxed List[Int].
; Failure leaves the scalar loop responsible for the precise first trap.
define i8 @vow_try_list_sum(ptr %list, i64 %lo, i64 %hi, ptr %acc) {
entry:
  %valid_start = icmp sge i64 %lo, 0
  %nonempty = icmp sgt i64 %hi, %lo
  %range = and i1 %valid_start, %nonempty
  %present = icmp ne ptr %list, null
  %eligible = and i1 %range, %present
  br i1 %eligible, label %check, label %fallback
check:
  %length_ptr = getelementptr {i32, i32, ptr, i64, i64, ptr}, ptr %list, i32 0, i32 3
  %length = load i64, ptr %length_ptr, align 8
  %within = icmp ule i64 %hi, %length
  br i1 %within, label %prepare, label %fallback
prepare:
  %initial = load i64, ptr %acc, align 8, !noalias !0
  %data_ptr = getelementptr {i32, i32, ptr, i64, i64, ptr}, ptr %list, i32 0, i32 5
  %data = load ptr, ptr %data_ptr, align 8
  br label %loop
loop:
  %i = phi i64 [%lo, %prepare], [%next, %loop]
  %sum = phi i64 [0, %prepare], [%added, %loop]
  %mask = phi i64 [0, %prepare], [%combined, %loop]
  %address = getelementptr i64, ptr %data, i64 %i
  %value = load i64, ptr %address, align 8, !alias.scope !0
  %sign = ashr i64 %value, 63
  %flipped = xor i64 %value, %sign
  %magnitude = sub i64 %flipped, %sign
  %combined = or i64 %mask, %magnitude
  %added = add i64 %sum, %value
  %next = add nuw i64 %i, 1
  %done = icmp eq i64 %next, %hi
  br i1 %done, label %verify, label %loop
verify:
  ; Distance to the nearer signed limit bounds displacement in either direction.
  ; OR bounds every element magnitude, including the unsigned magnitude of MIN.
  %seed_sign = ashr i64 %initial, 63
  %distance_from_middle = xor i64 %initial, %seed_sign
  %headroom = sub i64 9223372036854775807, %distance_from_middle
  %count = sub nuw i64 %hi, %lo
  %limit = udiv i64 %headroom, %count
  %fits = icmp ule i64 %combined, %limit
  br i1 %fits, label %commit, label %fallback
commit:
  %total = add i64 %initial, %added
  store i64 %total, ptr %acc, align 8, !noalias !0
  ret i8 1
fallback:
  ret i8 0
}

; The IR matcher passes a plain local accumulator and a separate heap buffer.
; Two list values may share that buffer. No scope covers the list header.
!0 = !{!1}
!1 = distinct !{!1, !2, !"list element storage"}
!2 = distinct !{!2, !"checked list sum"}
