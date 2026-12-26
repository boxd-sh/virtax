package main

import "fmt"

// caught, deferred by each call Rust makes into this archive, makes every
// end of the Go side on the call's own goroutine an answer of the call: the
// call ends with what stopped it said as its reason, unusable, since asking
// again reads the same bytes. Each call answers for itself and no other.
// A layer's reader defers it too, as it is read on a goroutine of mutate's
// own. What runs on a goroutine a library starts for itself, as the zstd
// decoder's below GOMAXPROCS > 1, it cannot reach.
func caught(answer func(reason string)) {
	if panicked := recover(); panicked != nil {
		answer(fmt.Sprintf("what it holds could not be read: %v", panicked))
	}
}
