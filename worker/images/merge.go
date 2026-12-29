package main

import (
	"archive/tar"
	"errors"
	"fmt"
	"io"
	"path/filepath"
	"strings"

	v1 "github.com/google/go-containerregistry/pkg/v1"
)

// The image specification's whiteouts (its layer.md): an entry named
// `.wh.<name>` removes <name>, and all under it, from the layers below its
// own; one named `.wh..wh..opq` in a directory makes the directory opaque,
// hiding everything the layers below have in it, while what its own layer
// has in it stays, before the marker or after it.
const (
	whiteout = ".wh."
	opaque   = ".wh..wh..opq"
)

// merged is the files of `img`'s layers as one tar, merged as the image
// specification has them. It is mutate.Extract of go-containerregistry
// v0.20.2 in all but two things: an opaque directory, which that does not
// know, and a whiteout that names no sibling, which that applies to its own
// directory or the one above: the same layers read in the same order, from the topmost down, each
// entry taken from the first layer that names it, names cleaned, headers
// kept as their layer has them (owner, mode, times, links) and written as
// PAX, a file that replaces a directory hiding what was below in it, and the
// tar ended before a failure to read a layer is told on the stream.
func merged(img v1.Image) io.ReadCloser {
	r, w := io.Pipe()
	go func() {
		w.CloseWithError(merge(img, w))
	}()
	return r
}

func merge(img v1.Image, w io.Writer) error {
	out := tar.NewWriter(w)
	defer out.Close()
	layers, err := img.Layers()
	if err != nil {
		return fmt.Errorf("retrieving image layers: %w", err)
	}
	// Each name taken, and whether it hides what the layers below have of it
	// and under it (a whiteout, or anything but a directory); the
	// directories made opaque by a layer above the one being read.
	taken := map[string]bool{}
	opaqued := map[string]bool{}
	for i := len(layers) - 1; i >= 0; i-- {
		from, err := layers[i].Uncompressed()
		if err != nil {
			return fmt.Errorf("reading layer contents: %w", err)
		}
		defer from.Close()
		// What this layer makes opaque hides only the layers below it: kept
		// aside until the whole layer is read.
		opaquedHere := map[string]bool{}
		files := tar.NewReader(from)
		for {
			header, err := files.Next()
			if errors.Is(err, io.EOF) {
				break
			}
			if err != nil {
				return fmt.Errorf("reading tar: %w", err)
			}
			header.Name = filepath.Clean(header.Name)
			header.Format = tar.FormatPAX
			base := filepath.Base(header.Name)
			dir := filepath.Dir(header.Name)
			if base == opaque {
				opaquedHere[dir] = true
				continue
			}
			removed := strings.HasPrefix(base, whiteout)
			if removed {
				base = base[len(whiteout):]
				// A whiteout names a sibling in its directory. One whose rest
				// names none ("", "." or "..") would remove its own directory
				// or the one above it, which no tool writes and the
				// specification does not have: it is passed over, neither
				// applied nor written to the disk. Not refused: the image
				// stays usable, and nothing of it is lost but a name that
				// could never be a file.
				if base == "" || base == "." || base == ".." {
					continue
				}
			}
			name := filepath.Join(dir, base)
			if header.Typeflag == tar.TypeDir {
				name = header.Name
			}
			if _, ok := taken[name]; ok {
				continue
			}
			if under(taken, name) || within(opaqued, name) {
				continue
			}
			taken[name] = removed || header.Typeflag != tar.TypeDir
			if removed {
				continue
			}
			if err := out.WriteHeader(header); err != nil {
				return err
			}
			if header.Size > 0 {
				if _, err := io.CopyN(out, files, header.Size); err != nil {
					return err
				}
			}
		}
		for dir := range opaquedHere {
			opaqued[dir] = true
		}
	}
	return nil
}

// under says whether a directory above `name` was taken as hiding what is
// under it: removed, or replaced by something not a directory.
func under(taken map[string]bool, name string) bool {
	for name != "" {
		dir := filepath.Dir(name)
		if dir == name {
			return false
		}
		if taken[dir] {
			return true
		}
		name = dir
	}
	return false
}

// within says whether `name` lies in a directory a layer above made opaque.
func within(opaqued map[string]bool, name string) bool {
	for name != "" {
		dir := filepath.Dir(name)
		if dir == name {
			return false
		}
		if opaqued[dir] {
			return true
		}
		name = dir
	}
	return false
}
