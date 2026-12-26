package main

import (
	"crypto/sha256"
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

// stopping is a layer's stream that stops the Go side as it is read.
type stopping struct{}

func (stopping) Read([]byte) (int, error) {
	var table []int
	return table[3], nil
}

func (stopping) Close() error { return nil }

// A layer whose stream stops the Go side as mutate's goroutine reads it ends
// that stream with an error, and the image is told what was wrong.
func TestALayerThatStopsTheGoSideEndsItsStream(t *testing.T) {
	found := &checks{}
	reader := &checkedReader{from: stopping{}, hash: sha256.New(), layer: &checkedLayer{at: 2, checks: found}}
	n, err := reader.Read(make([]byte, 8))
	if n != 0 || err == nil || !strings.Contains(err.Error(), "index out of range") {
		t.Fatalf("read %d, %v", n, err)
	}
	if wrong := found.wrong(); wrong == nil || !strings.HasPrefix(wrong.Error(), "layer 2 is not the tar it claims to be: ") {
		t.Fatalf("found %v", wrong)
	}
	if err := reader.Close(); err != nil {
		t.Fatalf("closed with %v", err)
	}
}
