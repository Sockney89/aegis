# Grammar & keywords

## Keywords

Aegis keeps its keyword list small on purpose (context efficiency). The full
set is:

```
struct  impl  fn  loop  while  break  continue
if  else  match  in  state
trait  for
let  mut  const  import
requires  ensures  old
emit  on  transition
return  ok  err  some  none
true  false
```

`@module` tags attach a domain namespace to a file (used by the cross-file
`import` path of the spec). Programs without module tags are simple: parse a
file, validate it, emit it.

## Top-level items

A source file is a sequence of top-level items:

```
state OrderState { Pending, Paid, Shipped }   // state machine
struct BankAccount { owner: String, mut balance: Int }
struct Box[T] { mut value: T }                // generic struct with type parameter
trait Greeter {                                // method set + contract spec
    requires self.energy > 0
    fn greet(self, name: String) -> String     // declaration, no body
}
impl Greeter for Loud {                        // trait impl
    requires self.energy > 0
    fn greet(self, name: String) -> String { ... }
}
impl BankAccount {
    fn deposit(mut self, amount: Int) -> Empty { ... }
}
struct Order { }
impl Order @ OrderState::Pending {             // state-guarded impl
    fn process_payment(mut self) { ... }
}
```

## Generic structs

Structs can have type parameters, enabling reusable data structures:

```
struct Box[T] {
    mut value: T
}

struct Pair[A, B] {
    first: A,
    second: B
}
```

Instantiate generic structs with concrete type arguments:

```
let int_box = Box[Int] { value: 42 }
let str_box = Box[String] { value: "hello" }
let pair = Pair[Int, String] { first: 1, second: "one" }
```

The compiler monomorphizes generic structs: each instantiation creates a
concrete struct with the type parameters substituted. For example, `Box[Int]`
becomes a struct with `value: Int`, and `Box[String]` becomes a separate
struct with `value: String`.

## Receivers

Methods take an explicit `self`. Use `mut self` to mutate fields, `self` to
read. Methods are called on values: `account.deposit(100)`. Scalar receivers
may be temporaries (`5.min(9)`, `16.0.sqrt()`, `"hi".is_hi()`); container
receivers (`List`, `Map`) must be named bindings.

## Name resolution & diagnostics

Semantic failures are reported as structured diagnostics with a category,
location, and message, e.g.:

```
semantic error [type] at 17:13: arg 0 of min: expected Int, got Str
```