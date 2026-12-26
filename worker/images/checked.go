package main

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"hash"
	"io"
	"sync"

	v1 "github.com/google/go-containerregistry/pkg/v1"
	"github.com/google/go-containerregistry/pkg/v1/mutate"
)

// checks keeps the first thing found wrong with an image's layers while
// they are extracted.
type checks struct {
	mu    sync.Mutex
	first error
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
	from, err := l.Layer.Uncompressed()
	if err != nil {
		return nil, fmt.Errorf("layer %d is not the tar it claims to be: %w", l.at, err)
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
		r.layer.checks.found(fmt.Errorf("layer %d is not the tar it claims to be: %s", r.layer.at, why))
	})
	n, err = r.from.Read(b)
	r.hash.Write(b[:n])
	if err != nil && !errors.Is(err, io.EOF) {
		r.failed = true
		r.layer.checks.found(fmt.Errorf("layer %d is not the tar it claims to be: %w", r.layer.at, err))
	}
	return n, err
}

func (r *checkedReader) Close() (err error) {
	defer r.from.Close()
	defer caught(func(why string) {
		r.layer.checks.found(fmt.Errorf("layer %d is not the tar it claims to be: %s", r.layer.at, why))
		err = nil
	})
	if r.failed {
		return nil
	}
	if _, err := io.Copy(r.hash, r.from); err != nil {
		r.layer.checks.found(fmt.Errorf("layer %d is not the tar it claims to be: %w", r.layer.at, err))
		return nil
	}
	got := hex.EncodeToString(r.hash.Sum(nil))
	if got != r.layer.diffID.Hex {
		r.layer.checks.found(fmt.Errorf("layer %d unpacks to sha256:%s, not to the diff id its config names, %s", r.layer.at, got, r.layer.diffID))
	}
	return nil
}

// extracted is the files of `img` as one tar, as mutate.Extract gives them,
// with each layer checked against its config's diff id. What is wrong is
// known only once the tar has been read to its end: see ended.
func extracted(img v1.Image) (io.ReadCloser, *checks, error) {
	file, err := img.ConfigFile()
	if err != nil {
		return nil, nil, err
	}
	layers, err := img.Layers()
	if err != nil {
		return nil, nil, err
	}
	diffIDs := file.RootFS.DiffIDs
	if len(diffIDs) != len(layers) {
		return nil, nil, fmt.Errorf("the image has %d layers and its config names %d diff ids", len(layers), len(diffIDs))
	}
	found := &checks{}
	checked := make([]v1.Layer, len(layers))
	for at, layer := range layers {
		if diffIDs[at].Algorithm != "sha256" {
			return nil, nil, fmt.Errorf("layer %d's diff id is not a sha256: %s", at, diffIDs[at])
		}
		checked[at] = &checkedLayer{Layer: layer, at: at, diffID: diffIDs[at], checks: found}
	}
	return mutate.Extract(&checkedImage{Image: img, layers: checked}), found, nil
}

// ended reads `from`, a tar that has been read up to its end, to the end of
// the stream: mutate.Extract ends its tar before it tells a layer it could
// not read, so a reader that stops at the tar's end never sees the failure.
// Then what the layers' checks found.
func (c *checks) ended(from io.Reader) error {
	if _, err := io.Copy(io.Discard, from); err != nil {
		return err
	}
	return c.wrong()
}
