Aegis Language Specification (v0.1)

This is the living specification for Aegis. OpenCode must adhere to these constraints and expand upon them as the type system and standard library grow.

1. Keywords Dictionary

Aegis maintains a deliberately tiny footprint of keywords to maximize LLM context windows.

struct, impl, fn, state

loop, break, continue

if, else, match

let, mut, const

requires, ensures, old

emit, on

return, ok, err

2. Type System & Memory

Composition over Inheritance: No class, no extends. Data is defined in struct and behavior in impl.

Stack-by-Default: The compiler attempts to allocate everything on the stack. If data must escape the stack, the compiler implicitly wraps it in an ARC (Automatic Reference Count) pointer. The AI does not need to specify Box or Rc.

No Nulls: The concept of null does not exist. Optional values must use a generic Option[T].

3. Concurrency (The Actor Model)

All structs are implicitly thread-safe. There are no mutexes or semaphores. Variables cannot be shared across execution contexts.

Structs communicate via the built-in event system.

Sending: emit DomainEvent.Action(payload)

Receiving: on DomainEvent.Action(payload) { ... }

4. Control Flow

One Loop: There are no while, do-while, or for(i=0...) loops. Only loop.

loop item in items { ... } // Iteration
loop { ... }               // Infinite (requires break)


Errors as Values: No try, catch, or throw. Functions return a Result[T, Error]. The compiler halts if the returned Error is not explicitly handled or propagated.

5. AI-Optimized Constructs

5.1 Design by Contract

Functions can declare prerequisites and post-execution guarantees. This helps the LLM anchor its logic.

impl BankAccount {
    requires amount > 0
    ensures self.balance == old(self.balance) + amount
    fn deposit(mut self, amount: Int) -> Result[Empty, Error] {
        self.balance = self.balance + amount
        return ok
    }
}


5.2 Native State Machines

To prevent temporal hallucinations (AI forgetting what state an application is in), states are first-class citizens.

state OrderState {
    Pending, Paid, Shipped
}

// The compiler enforces that transition methods are only available 
// when the struct is in the correct state.
impl Order @ OrderState::Pending {
    fn process_payment(mut self) {
        // ... logic ...
        self.transition(OrderState::Paid)
    }
}


5.3 Tag-Based Modules

No folder-path imports. The AI imports namespaces globally via tags.

@module user_auth

struct User { ... }


To use in another file:

import @user_auth

fn login(user: user_auth.User) { ... }


6. Standard Library (Initial Directives)

The std library must be highly generous. AI shouldn't write custom HashMaps or string manipulation algorithms. Provide optimized, single-way-to-do-it implementations for:

std.Collections (List, Map, Set)

std.Net (HTTP client/server native implementations)

std.IO (File system operations returning strict Result types)

7. Compilation Targets

Compilation is target-parameterized. `--target <triple>` selects the codegen target (effective target = CLI > `AEGIS_TARGET` env > host), and emitted objects follow that target's format (COFF/ELF) and ABI. The language surface is target-independent; only the runtime ships per target as prebuilt objects so the toolchain can be distributed without its C source. Initially supported: x86_64-pc-windows-msvc and x86_64-unknown-linux-gnu.