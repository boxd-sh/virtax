package main

import (
	"strings"
	"testing"
)

// What stops the Go side on the call's goroutine becomes the call's answer,
// said in its reason, and the call returns.
func TestWhatStopsTheCallIsItsAnswer(t *testing.T) {
	var said string
	func() {
		defer caught(func(reason string) { said = reason })
		var table []int
		_ = table[3]
	}()
	if !strings.HasPrefix(said, "what it holds could not be read: runtime error: index out of range") {
		t.Fatalf("said %q", said)
	}
}

// A call that does not panic is answered as it answered itself.
func TestACallThatEndsIsLeftAsItIs(t *testing.T) {
	said := "unsaid"
	func() {
		defer caught(func(reason string) { said = reason })
	}()
	if said != "unsaid" {
		t.Fatalf("said %q", said)
	}
}
