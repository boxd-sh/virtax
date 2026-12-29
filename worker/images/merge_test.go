package main

import (
	"archive/tar"
	"bytes"
	"io"
	"sort"
	"strings"
	"testing"

	v1 "github.com/google/go-containerregistry/pkg/v1"
	"github.com/google/go-containerregistry/pkg/v1/empty"
	"github.com/google/go-containerregistry/pkg/v1/mutate"
	"github.com/google/go-containerregistry/pkg/v1/random"
	"github.com/google/go-containerregistry/pkg/v1/tarball"
)

// entry is one entry of a layer: a directory when it ends with "/", a hard
// link to `link` when `link` is given, else a file holding `text`.
type entry struct {
	name, text, link string
}

func layerOf(t *testing.T, entries ...entry) v1.Layer {
	t.Helper()
	var b bytes.Buffer
	w := tar.NewWriter(&b)
	for _, e := range entries {
		header := &tar.Header{Name: e.name, Mode: 0o644, Uid: 7, Gid: 9}
		switch {
		case strings.HasSuffix(e.name, "/"):
			header.Typeflag, header.Mode = tar.TypeDir, 0o755
		case e.link != "":
			header.Typeflag, header.Linkname = tar.TypeLink, e.link
		default:
			header.Typeflag, header.Size = tar.TypeReg, int64(len(e.text))
		}
		if err := w.WriteHeader(header); err != nil {
			t.Fatal(err)
		}
		if _, err := w.Write([]byte(e.text)); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	layer, err := tarball.LayerFromOpener(func() (io.ReadCloser, error) {
		return io.NopCloser(bytes.NewReader(b.Bytes())), nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return layer
}

// files is what the disk is made of for an image of `layers`, the lowest
// first: each name with what it holds, "/" for a directory, "-> x" for a
// hard link to x.
func files(t *testing.T, layers ...v1.Layer) map[string]string {
	t.Helper()
	img, err := mutate.AppendLayers(empty.Image, layers...)
	if err != nil {
		t.Fatal(err)
	}
	from, found, err := extracted(img, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer from.Close()
	got := map[string]string{}
	r := tar.NewReader(from)
	for {
		header, err := r.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatal(err)
		}
		switch header.Typeflag {
		case tar.TypeDir:
			got[header.Name] = "/"
		case tar.TypeLink:
			got[header.Name] = "-> " + header.Linkname
		default:
			text, _ := io.ReadAll(r)
			got[header.Name] = string(text)
		}
		if header.Uid != 7 || header.Gid != 9 {
			t.Errorf("%s does not keep its owner: %d:%d", header.Name, header.Uid, header.Gid)
		}
	}
	if err := found.ended(from); err != nil {
		t.Fatal(err)
	}
	return got
}

func same(t *testing.T, got map[string]string, want map[string]string) {
	t.Helper()
	names := func(m map[string]string) string {
		var all []string
		for name, text := range m {
			all = append(all, name+"="+text)
		}
		sort.Strings(all)
		return strings.Join(all, " ")
	}
	if names(got) != names(want) {
		t.Errorf("the disk holds %s, not %s", names(got), names(want))
	}
}

// A directory a later layer removes and makes again holds only what that
// layer put in it, whether its opaque marker comes first in its layer or
// last: nothing the layers below had in it, in it or deeper.
func TestADirectoryMadeOpaqueHoldsNothingTheLayersBelowHadInIt(t *testing.T) {
	below := layerOf(t,
		entry{name: "app/"}, entry{name: "app/old.conf", text: "old"},
		entry{name: "app/sub/"}, entry{name: "app/sub/older.conf", text: "older"},
		entry{name: "etc/kept", text: "kept"})
	want := map[string]string{"app": "/", "app/new.conf": "new", "etc/kept": "kept"}
	first := layerOf(t, entry{name: "app/"}, entry{name: "app/.wh..wh..opq"}, entry{name: "app/new.conf", text: "new"})
	same(t, files(t, below, first), want)
	last := layerOf(t, entry{name: "app/"}, entry{name: "app/new.conf", text: "new"}, entry{name: "app/.wh..wh..opq"})
	same(t, files(t, below, last), want)
}

// An opaque directory hides only what the layers below its own have: a
// layer above it may put files in it again.
func TestALayerAboveAnOpaqueDirectoryAddsToIt(t *testing.T) {
	below := layerOf(t, entry{name: "app/"}, entry{name: "app/old.conf", text: "old"})
	opaqued := layerOf(t, entry{name: "app/"}, entry{name: "app/.wh..wh..opq"}, entry{name: "app/new.conf", text: "new"})
	above := layerOf(t, entry{name: "app/later.conf", text: "later"})
	same(t, files(t, below, opaqued, above),
		map[string]string{"app": "/", "app/new.conf": "new", "app/later.conf": "later"})
}

// A whiteout of one file removes that file and keeps the rest.
func TestAWhiteoutOfOneFileRemovesItAlone(t *testing.T) {
	below := layerOf(t, entry{name: "app/"}, entry{name: "app/a", text: "a"}, entry{name: "app/b", text: "b"})
	above := layerOf(t, entry{name: "app/.wh.a"})
	same(t, files(t, below, above), map[string]string{"app": "/", "app/b": "b"})
}

// A file that replaces a directory hides all that was in the directory, and
// a hard link is kept as its layer has it.
func TestAFileReplacingADirectoryHidesItAndAHardLinkStays(t *testing.T) {
	below := layerOf(t, entry{name: "data/"}, entry{name: "data/inner", text: "inner"},
		entry{name: "bin/"}, entry{name: "bin/tool", text: "tool"})
	above := layerOf(t, entry{name: "data", text: "now a file"}, entry{name: "bin/alias", link: "bin/tool"})
	same(t, files(t, below, above), map[string]string{
		"data": "now a file", "bin": "/", "bin/tool": "tool", "bin/alias": "-> bin/tool",
	})
}

// For an image with no opaque directory the tar is mutate.Extract's, byte
// for byte: random images, and one with whiteouts of single files, a file
// replacing a directory and a hard link.
func TestWithNoOpaqueDirectoryTheTarIsMutateExtractsByteForByte(t *testing.T) {
	images := []v1.Image{}
	for _, layers := range []int64{1, 3, 6} {
		img, err := random.Image(4096, layers)
		if err != nil {
			t.Fatal(err)
		}
		images = append(images, img)
	}
	crafted, err := mutate.AppendLayers(empty.Image,
		layerOf(t, entry{name: "./app/"}, entry{name: "app/a", text: "a"}, entry{name: "data/"}, entry{name: "data/x", text: "x"}),
		layerOf(t, entry{name: "app/.wh.a"}, entry{name: "data", text: "file"}, entry{name: "app/b", link: "data"}))
	if err != nil {
		t.Fatal(err)
	}
	images = append(images, crafted)
	for at, img := range images {
		ours, err := io.ReadAll(merged(img))
		if err != nil {
			t.Fatal(err)
		}
		theirs, err := io.ReadAll(mutate.Extract(img))
		if err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(ours, theirs) {
			t.Errorf("image %d: the merge's tar is not mutate.Extract's (%d bytes against %d)", at, len(ours), len(theirs))
		}
	}
}

// A whiteout whose rest names no sibling (".wh.", ".wh..", ".wh...") is no
// whiteout: it removes neither its own directory nor the one above it, and
// is not written to the disk either.
func TestAWhiteoutThatNamesNoSiblingRemovesNothing(t *testing.T) {
	below := layerOf(t, entry{name: "app/"}, entry{name: "app/a", text: "a"},
		entry{name: "app/sub/"}, entry{name: "app/sub/b", text: "b"})
	above := layerOf(t, entry{name: "app/sub/.wh."}, entry{name: "app/sub/.wh.."}, entry{name: "app/sub/.wh..."})
	same(t, files(t, below, above), map[string]string{
		"app": "/", "app/a": "a", "app/sub": "/", "app/sub/b": "b",
	})
}
