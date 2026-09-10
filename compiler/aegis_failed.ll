; ModuleID = 'aegis_module'
source_filename = "aegis_module"
target triple = "x86_64-pc-windows-msvc"

%aegis.Order = type { i1, i64 }
%aegis.Holder = type { { i64, ptr } }

@aegis.str.1 = global [2 x i8] c"x\00"

declare void @aegis_assert_fail(ptr)

define void @aegis_Order_process_payment(ptr %0) {
entry:
  call void @aegis_event_OrderPaid(ptr %0)
  %state = getelementptr inbounds nuw %aegis.Order, ptr %0, i32 0, i32 1
  store i64 1, ptr %state, align 4
  ret void
}

define void @aegis_event_OrderPaid(ptr %0) {
entry:
  ret void
}

define i1 @aegis_Order_can_ship(ptr %0) {
entry:
  %state = getelementptr inbounds nuw %aegis.Order, ptr %0, i32 0, i32 1
  %state1 = load i64, ptr %state, align 4
  %1 = icmp eq i64 %state1, 1
  br i1 %1, label %if.then, label %if.join

if.then:                                          ; preds = %entry
  ret i1 true

if.join:                                          ; preds = %entry
  ret i1 false
}

define i64 @aegis_Order_kind(ptr %0) {
entry:
  %state = getelementptr inbounds nuw %aegis.Order, ptr %0, i32 0, i32 1
  %state1 = load i64, ptr %state, align 4
  %1 = icmp eq i64 %state1, 0
  br i1 %1, label %match.arm, label %match.test

match.join:                                       ; No predecessors!
  ret i64 0

match.arm:                                        ; preds = %entry
  ret i64 10

match.test:                                       ; preds = %entry
  %2 = icmp eq i64 %state1, 1
  br i1 %2, label %match.arm2, label %match.test3

match.arm2:                                       ; preds = %match.test
  ret i64 20

match.test3:                                      ; preds = %match.test
  %3 = icmp eq i64 %state1, 2
  br i1 %3, label %match.arm4, label %match.test5

match.arm4:                                       ; preds = %match.test3
  ret i64 30

match.test5:                                      ; preds = %match.test3
}

define i64 @aegis_ListStats_sum(ptr %0, { i64, ptr } %1) {
entry:
  %item_5 = alloca i64, align 8
  %_i_4 = alloca i64, align 8
  %_it_3 = alloca { i64, ptr }, align 8
  %total_2 = alloca i64, align 8
  %xs_1 = alloca { i64, ptr }, align 8
  store { i64, ptr } %1, ptr %xs_1, align 8
  store i64 0, ptr %total_2, align 4
  %xs = load { i64, ptr }, ptr %xs_1, align 8
  store { i64, ptr } %xs, ptr %_it_3, align 8
  %it = load { i64, ptr }, ptr %_it_3, align 8
  %it.rt = extractvalue { i64, ptr } %it, 1
  store i64 0, ptr %_i_4, align 4
  br label %loop.cond

loop.cond:                                        ; preds = %loop.inc, %entry
  %i = load i64, ptr %_i_4, align 4
  %len = call i64 @aegis_list_len(ptr %it.rt)
  %has = icmp slt i64 %i, %len
  br i1 %has, label %loop.body, label %loop.exit

loop.body:                                        ; preds = %loop.cond
  %i1 = load i64, ptr %_i_4, align 4
  %item = call i64 @aegis_list_get(ptr %it.rt, i64 %i1)
  store i64 %item, ptr %item_5, align 4
  %total = load i64, ptr %total_2, align 4
  %item2 = load i64, ptr %item_5, align 4
  %2 = add i64 %total, %item2
  store i64 %2, ptr %total_2, align 4
  br label %loop.inc

loop.inc:                                         ; preds = %loop.body
  %i3 = load i64, ptr %_i_4, align 4
  %"i+1" = add i64 %i3, 1
  store i64 %"i+1", ptr %_i_4, align 4
  br label %loop.cond

loop.exit:                                        ; preds = %loop.cond
  %total4 = load i64, ptr %total_2, align 4
  ret i64 %total4
}

declare i64 @aegis_list_len(ptr)

declare i64 @aegis_list_get(ptr, i64)

define i64 @aegis_ListStats_avg(ptr %0, { i64, ptr } %1) {
entry:
  %n_2 = alloca i64, align 8
  %xs_1 = alloca { i64, ptr }, align 8
  store { i64, ptr } %1, ptr %xs_1, align 8
  %l = load { i64, ptr }, ptr %xs_1, align 8
  %l.rt = extractvalue { i64, ptr } %l, 1
  %len = call i64 @aegis_list_len(ptr %l.rt)
  store i64 %len, ptr %n_2, align 4
  %n = load i64, ptr %n_2, align 4
  %2 = icmp sgt i64 %n, 0
  br i1 %2, label %if.then, label %if.join

if.then:                                          ; preds = %entry
  %xs = load { i64, ptr }, ptr %xs_1, align 8
  %sum = call i64 @aegis_ListStats_sum(ptr %0, { i64, ptr } %xs)
  %n1 = load i64, ptr %n_2, align 4
  %3 = sdiv i64 %sum, %n1
  ret i64 %3

if.join:                                          ; preds = %entry
  ret i64 0
}

define i64 @aegis_Holder_add(ptr %0, i64 %1) {
entry:
  %v_1 = alloca i64, align 8
  store i64 %1, ptr %v_1, align 4
  %items = getelementptr inbounds nuw %aegis.Holder, ptr %0, i32 0, i32 0
  %l = load { i64, ptr }, ptr %items, align 8
  %l.rt = extractvalue { i64, ptr } %l, 1
  %v = load i64, ptr %v_1, align 4
  %append = call i64 @aegis_list_append(ptr %l.rt, i64 %v)
  %items1 = getelementptr inbounds nuw %aegis.Holder, ptr %0, i32 0, i32 0
  %l2 = load { i64, ptr }, ptr %items1, align 8
  %l.rt3 = extractvalue { i64, ptr } %l2, 1
  %len = call i64 @aegis_list_len(ptr %l.rt3)
  ret i64 %len
}

declare i64 @aegis_list_append(ptr, i64)

define i1 @aegis_Holder_check(ptr %0, ptr %1) {
entry:
  %name_1 = alloca ptr, align 8
  store ptr %1, ptr %name_1, align 8
  %name = load ptr, ptr %name_1, align 8
  %strcmp = call i64 @aegis_str_eq(ptr %name, ptr @aegis.str.1)
  %bool = icmp ne i64 %strcmp, 0
  %items = getelementptr inbounds nuw %aegis.Holder, ptr %0, i32 0, i32 0
  %l = load { i64, ptr }, ptr %items, align 8
  %l.rt = extractvalue { i64, ptr } %l, 1
  %len = call i64 @aegis_list_len(ptr %l.rt)
  %2 = icmp sgt i64 %len, 3
  %3 = and i1 %bool, %2
  ret i1 %3
}

declare i64 @aegis_str_eq(ptr, ptr)
