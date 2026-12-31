package main

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"hash"
	"io"
	"sync"
	"sync/atomic"

	v1 "github.com/google/go-containerregistry/pkg/v1"
	"github.com/google/go-containerregistry/pkg/v1/partial"
)

// checks keeps the first thing found wrong with an image's layers while
// they are extracted, and counts what they unpack to: every byte read of
// them, decompressed and held to their diff ids, written or not.
type checks struct {
	mu    sync.Mutex
	first error
	// most is the most the layers may unpack to in all; none when 0.
	most     int64
	unpacked atomic.Int64
	past     atomic.Pointer[error]
	// whole is which layers' answers ended whole by their own framing.
	whole *ends
}

// read counts n more bytes unpacked, and answers how many of them lie
// within most, refusing the rest.
func (c *checks) read(n int) (int, error) {
	total := c.unpacked.Add(int64(n))
	if c.most == 0 || total <= c.most {
		return n, nil
	}
	within := max(c.most-(total-int64(n)), 0)
	err := oursf("the image's layers unpack to more than %d bytes, the most a disk of its size takes in", c.most)
	c.past.CompareAndSwap(nil, &err)
	return int(within), err
}

// beyond is why the layers' unpacking was ended past most, if it was: what
// a failure of the files made of them is told as.
func (c *checks) beyond() error {
	if past := c.past.Load(); past != nil {
		return *past
	}
	return nil
}

func (c *checks) found(err error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.first == nil {
		c.first = err
	}
}

func (c *checks) wrong() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.first
}

// checkedImage gives its layers checked against the diff ids its config
// names.
type checkedImage struct {
	v1.Image
	layers []v1.Layer
}

func (i *checkedImage) Layers() ([]v1.Layer, error) {
	return i.layers, nil
}

type checkedLayer struct {
	v1.Layer
	at     int
	diffID v1.Hash
	checks *checks
}

func (l *checkedLayer) Uncompressed() (io.ReadCloser, error) {
	unpacked, err := partial.CompressedToLayer(&onTheWire{Layer: l.Layer, whole: l.checks.whole})
	if err != nil {
		return nil, oursf("layer %d is not the tar it claims to be: %w", l.at, err)
	}
	from, err := unpacked.Uncompressed()
	if err != nil {
		return nil, oursf("layer %d is not the tar it claims to be: %w", l.at, err)
	}
	return &checkedReader{from: from, hash: sha256.New(), layer: l}, nil
}

// checkedReader hashes a layer's tar as it is read and, when it is closed,
// reads what is left of it and holds it to the layer's diff id: a layer
// read only up to its tar's end is still read whole.
type checkedReader struct {
	from   io.ReadCloser
	hash   hash.Hash
	layer  *checkedLayer
	failed bool
}

func (r *checkedReader) Read(b []byte) (n int, err error) {
	defer caught(func(why string) {
		n, err = 0, errors.New(why)
		r.failed = true
		r.layer.checks.found(oursf("layer %d is not the tar it claims to be: %s", r.layer.at, why))
	})
	n, err = r.from.Read(b)
	r.hash.Write(b[:n])
	if within, over := r.layer.checks.read(n); over != nil {
		r.failed = true
		r.layer.checks.found(over)
		return within, over
	}
	if err != nil && !errors.Is(err, io.EOF) {
		r.failed = true
		r.layer.checks.found(oursf("layer %d is not the tar it claims to be: %w", r.layer.at, err))
	}
	return n, err
}

func (r *checkedReader) Close() (err error) {
	defer r.from.Close()
	defer caught(func(why string) {
		r.layer.checks.found(oursf("layer %d is not the tar it claims to be: %s", r.layer.at, why))
		err = nil
	})
	if r.failed {
		return nil
	}
	// What is left is read through Read, so that it is hashed and counted
	// as the rest was, and a read past the most ends the drain.
	if _, err := io.Copy(io.Discard, struct{ io.Reader }{r}); err != nil || r.failed {
		if !r.failed {
			r.layer.checks.found(oursf("layer %d is not the tar it claims to be: %w", r.layer.at, err))
		}
		return nil
	}
	got := hex.EncodeToString(r.hash.Sum(nil))
	if got != r.layer.diffID.Hex {
		r.layer.checks.found(oursf("layer %d unpacks to sha256:%s, not to the diff id its config names, %s", r.layer.at, got, r.layer.diffID))
	}
	return nil
}

// extracted is the files of `img` as one tar, as merged gives them (a
// file a layer above hides is kept, past what is held in memory, in
// `scratch`, on the worker's disk),
// with each layer checked against its config's diff id, and its layers'
// unpacking ended past `most` bytes in all (none when 0). What is wrong is
// known only once the tar has been read to its end: see ended.
func extracted(img v1.Image, most int64, scratch string, whole *ends) (io.ReadCloser, *checks, error) {
	file, err := img.ConfigFile()
	if err != nil {
		return nil, nil, bodyCut(err)
	}
	layers, err := img.Layers()
	if err != nil {
		return nil, nil, err
	}
	diffIDs := file.RootFS.DiffIDs
	if len(diffIDs) != len(layers) {
		return nil, nil, oursf("the image has %d layers and its config names %d diff ids", len(layers), len(diffIDs))
	}
	found := &checks{most: most, whole: whole}
	checked := make([]v1.Layer, len(layers))
	for at, layer := range layers {
		if diffIDs[at].Algorithm != "sha256" {
			return nil, nil, oursf("layer %d's diff id is not a sha256", at)
		}
		checked[at] = &checkedLayer{Layer: layer, at: at, diffID: diffIDs[at], checks: found}
	}
	return merged(&checkedImage{Image: img, layers: checked}, scratch), found, nil
}

// ended reads `from`, a tar that has been read up to its end, to the end of
// the stream: merged ends its tar before it tells a layer it could not read,
// so a reader that stops at the tar's end never sees the failure. Then what
// the layers' checks found.
func (c *checks) ended(from io.Reader) error {
	if _, err := io.Copy(io.Discard, from); err != nil {
		return err
	}
	return c.wrong()
}

// onTheWire is a layer as it comes from the registry, its bytes read
// through [wire] before they are decompressed.
type onTheWire struct {
	v1.Layer
	whole *ends
}

func (l *onTheWire) Compressed() (io.ReadCloser, error) {
	size, err := l.Layer.Size()
	if err != nil {
		return nil, err
	}
	from, err := l.Layer.Compressed()
	if err != nil {
		return nil, err
	}
	digest, err := l.Layer.Digest()
	if err != nil {
		return nil, err
	}
	return &wire{from: from, size: size, blob: digest.String(), whole: l.whole}, nil
}

// wire is a layer's bytes as they come, before any decoder reads them. A
// read that fails before the size its manifest gives has come is the
// download cut short (the body ended before its length or its last chunk,
// a connection closed or reset, a body with neither that ended early), which
// asking again may mend; but not when the registry's answer ended whole by
// its own length or last chunk: the blob itself is then shorter than its
// manifest says, which cannot get better. One that came whole and whose
// gzip or tar stops short fails in the decoder above, past this, and cannot
// get better either.
type wire struct {
	from       io.ReadCloser
	size, read int64
	blob       string
	whole      *ends
}

func (w *wire) Read(b []byte) (int, error) {
	n, err := w.from.Read(b)
	w.read += int64(n)
	if err != nil && err != io.EOF && w.read < w.size && !w.whole.endedWhole(w.blob) {
		return n, &cutLayer{read: w.read, size: w.size, err: err}
	}
	return n, err
}

func (w *wire) Close() error {
	return w.from.Close()
}

// cutLayer is a layer's download that stopped before all its bytes came.
type cutLayer struct {
	read, size int64
	err        error
}

func (c *cutLayer) Error() string {
	return fmt.Sprintf("the layer's bytes stopped after %d of the %d its manifest gives: %s", c.read, c.size, c.err.Error())
}

func (c *cutLayer) Unwrap() error { return c.err }
