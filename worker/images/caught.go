package main

import "fmt"

// caught, deferred by each call Rust makes into this archive, makes every
// end of the Go side on the call's own goroutine an answer of the call: the
// call ends with what stopped it said as its reason, unusable, since asking
// again reads the same bytes. Each call answers for itself and no other.
func caught(answer func(reason string)) {
	if panicked := recover(); panicked != nil {
		answer(fmt.Sprintf("what it holds could not be read: %v", panicked))
	}
}
