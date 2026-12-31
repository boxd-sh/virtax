package main

import (
	"archive/tar"
	"bytes"
	"fmt"
	"io"
	"math/rand"
	"os"
	"path"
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
	from, found, err := extracted(img, 0, t.TempDir(), nil)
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
		ours, err := io.ReadAll(merged(img, t.TempDir()))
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

// A file with two names, which its layer holds once under the first and as a
// hard link under the other: a layer above that replaces the first keeps the
// file's own content under the other name, and so does one that removes it.
// A third name stays a link, to the name the content went to.
func TestAFileWithTwoNamesKeepsItsContentUnderTheNameThatStays(t *testing.T) {
	below := layerOf(t, entry{name: "bin/"}, entry{name: "bin/a", text: "tool"},
		entry{name: "bin/b", link: "bin/a"}, entry{name: "bin/c", link: "bin/a"})
	replaced := layerOf(t, entry{name: "bin/a", text: "new"})
	same(t, files(t, below, replaced), map[string]string{
		"bin": "/", "bin/a": "new", "bin/b": "tool", "bin/c": "-> bin/b",
	})
	removed := layerOf(t, entry{name: "bin/.wh.a"})
	same(t, files(t, below, removed), map[string]string{
		"bin": "/", "bin/b": "tool", "bin/c": "-> bin/b",
	})
}

// A name is the same name whether a layer writes it from the root or not: a
// file replaced, one removed and a directory made opaque, each way round.
func TestANameWrittenFromTheRootIsTheSameName(t *testing.T) {
	for _, way := range []struct{ below, above string }{{"/", ""}, {"", "/"}} {
		below := layerOf(t, entry{name: way.below + "app/"}, entry{name: way.below + "app/x", text: "old"},
			entry{name: way.below + "app/y", text: "y"}, entry{name: way.below + "etc/"},
			entry{name: way.below + "etc/conf.d/"}, entry{name: way.below + "etc/conf.d/old", text: "old"})
		above := layerOf(t, entry{name: way.above + "app/x", text: "new"}, entry{name: way.above + "app/.wh.y"},
			entry{name: way.above + "etc/conf.d/"}, entry{name: way.above + "etc/conf.d/.wh..wh..opq"},
			entry{name: way.above + "etc/conf.d/new", text: "new"})
		same(t, files(t, below, above), map[string]string{
			"app": "/", "app/x": "new", "etc": "/", "etc/conf.d": "/", "etc/conf.d/new": "new",
		})
	}
}

// A name that climbs with ".." stays within the disk's root.
func TestANameThatClimbsStaysWithinTheRoot(t *testing.T) {
	same(t, files(t, layerOf(t, entry{name: "../../etc/x", text: "x"}, entry{name: "a/../../b", text: "b"})),
		map[string]string{"etc/x": "x", "b": "b"})
}

// A hidden file past what is kept in memory goes to a temporary file, and
// its content reaches the name that stays all the same.
func TestAHiddenFilePastTheMemoryBoundKeepsItsContentToo(t *testing.T) {
	was := hiddenInMemory
	hiddenInMemory = 4
	defer func() { hiddenInMemory = was }()
	below := layerOf(t, entry{name: "bin/"}, entry{name: "bin/a", text: "a tool of many bytes"},
		entry{name: "bin/b", link: "bin/a"})
	above := layerOf(t, entry{name: "bin/.wh.a"})
	same(t, files(t, below, above), map[string]string{"bin": "/", "bin/b": "a tool of many bytes"})
}

// A conversion that fails half way, past a big hidden file kept in the
// scratch directory, leaves nothing there: a kept file is removed from it
// the moment it is made.
func TestAConversionThatFailsHalfWayLeavesNothingInTheScratchDirectory(t *testing.T) {
	was := hiddenInMemory
	hiddenInMemory = 4
	defer func() { hiddenInMemory = was }()
	broken, err := tarball.LayerFromOpener(func() (io.ReadCloser, error) {
		return io.NopCloser(strings.NewReader("this is no tar")), nil
	})
	if err != nil {
		t.Fatal(err)
	}
	below := layerOf(t, entry{name: "bin/"}, entry{name: "bin/a", text: "a tool of many bytes"},
		entry{name: "bin/b", link: "bin/a"})
	above := layerOf(t, entry{name: "bin/.wh.a"})
	img, err := mutate.AppendLayers(empty.Image, broken, below, above)
	if err != nil {
		t.Fatal(err)
	}
	scratch := t.TempDir()
	from, _, err := extracted(img, 0, scratch, nil)
	if err != nil {
		t.Fatal(err)
	}
	_, err = io.ReadAll(from)
	from.Close()
	if err == nil {
		t.Fatal("a layer that is no tar fails the conversion")
	}
	left, err := os.ReadDir(scratch)
	if err != nil {
		t.Fatal(err)
	}
	if len(left) != 0 {
		t.Errorf("the scratch directory keeps %d entries after the failure", len(left))
	}
}

// A name a layer gives twice (an appended tar) keeps its first entry, and a
// link of that layer to the name is a link to that one, so the two agree;
// and so do they when a layer above hides the name.
func TestANameGivenTwiceInALayerAndALinkToItAgree(t *testing.T) {
	twice := layerOf(t, entry{name: "bin/"}, entry{name: "bin/a", text: "first"},
		entry{name: "bin/a", text: "second"}, entry{name: "bin/b", link: "bin/a"})
	same(t, files(t, twice), map[string]string{"bin": "/", "bin/a": "first", "bin/b": "-> bin/a"})
	above := layerOf(t, entry{name: "bin/.wh.a"})
	same(t, files(t, twice, above), map[string]string{"bin": "/", "bin/b": "first"})
}

// The base of the layers below: a directory with a file and a directory in
// it, and a file beside it that nothing touches.
func appWithOldFiles(t *testing.T) v1.Layer {
	return layerOf(t,
		entry{name: "app/"}, entry{name: "app/old.conf", text: "old"},
		entry{name: "app/sub/"}, entry{name: "app/sub/older.conf", text: "older"},
		entry{name: "etc/kept", text: "kept"})
}

var appMadeAgain = map[string]string{"app": "/", "app/new.conf": "new", "etc/kept": "kept"}

// A directory a layer removes holds nothing the layers below had in it when
// a layer above makes it again: the next one, or one further up.
func TestADirectoryRemovedAndMadeAgainAboveHoldsOnlyWhatIsMadeAgain(t *testing.T) {
	removed := layerOf(t, entry{name: ".wh.app"})
	again := layerOf(t, entry{name: "app/"}, entry{name: "app/new.conf", text: "new"})
	same(t, files(t, appWithOldFiles(t), removed, again), appMadeAgain)
	between := layerOf(t, entry{name: "etc/kept", text: "kept"})
	same(t, files(t, appWithOldFiles(t), removed, between, again), appMadeAgain)
}

// The same when the layer between has a file in the directory's place, or a
// link: what it replaced is gone for every layer above.
func TestADirectoryReplacedByAFileAndMadeAgainAboveHoldsOnlyWhatIsMadeAgain(t *testing.T) {
	again := layerOf(t, entry{name: "app/"}, entry{name: "app/new.conf", text: "new"})
	file := layerOf(t, entry{name: "app", text: "a file"})
	same(t, files(t, appWithOldFiles(t), file, again), appMadeAgain)
	link := layerOf(t, entry{name: "app", link: "etc/kept"})
	same(t, files(t, appWithOldFiles(t), link, again), appMadeAgain)
}

// A layer that removes a directory and makes it again, in either order,
// removes what the layers below had there and keeps what it puts there.
func TestALayerThatRemovesADirectoryAndMakesItAgainKeepsOnlyItsOwn(t *testing.T) {
	first := layerOf(t, entry{name: ".wh.app"}, entry{name: "app/"}, entry{name: "app/new.conf", text: "new"})
	same(t, files(t, appWithOldFiles(t), first), appMadeAgain)
	last := layerOf(t, entry{name: "app/"}, entry{name: "app/new.conf", text: "new"}, entry{name: ".wh.app"})
	same(t, files(t, appWithOldFiles(t), last), appMadeAgain)
	unmade := layerOf(t, entry{name: ".wh.app"}, entry{name: "app/new.conf", text: "new"})
	same(t, files(t, appWithOldFiles(t), unmade), map[string]string{"app/new.conf": "new", "etc/kept": "kept"})
}

// A whiteout removes only what the layers below its own have: a file its own
// layer puts under that name stays, whichever comes first.
func TestAWhiteoutLeavesTheFileItsOwnLayerPutsThere(t *testing.T) {
	for _, layer := range [][]entry{
		{{name: "app/.wh.old.conf"}, {name: "app/old.conf", text: "new"}},
		{{name: "app/old.conf", text: "new"}, {name: "app/.wh.old.conf"}},
	} {
		same(t, files(t, appWithOldFiles(t), layerOf(t, layer...)), map[string]string{
			"app": "/", "app/old.conf": "new", "app/sub": "/", "app/sub/older.conf": "older", "etc/kept": "kept",
		})
	}
}

// A whiteout of a file under a directory made again removes that file of the
// layer that made it again and keeps the rest of it.
func TestAWhiteoutUnderADirectoryMadeAgainRemovesThatFileAlone(t *testing.T) {
	removed := layerOf(t, entry{name: ".wh.app"})
	again := layerOf(t, entry{name: "app/"}, entry{name: "app/new.conf", text: "new"}, entry{name: "app/old.conf", text: "again"})
	above := layerOf(t, entry{name: "app/.wh.old.conf"})
	same(t, files(t, appWithOldFiles(t), removed, again, above), appMadeAgain)
}

// A whiteout that removes a directory leaves a hard link to a file in it that
// stays elsewhere, with the file's content, and the directory made again
// above has nothing of the old one.
func TestADirectoryRemovedLeavesAHardLinkElsewhereItsContent(t *testing.T) {
	below := layerOf(t, entry{name: "data/"}, entry{name: "data/inner", text: "inner"},
		entry{name: "bin/"}, entry{name: "bin/alias", link: "data/inner"})
	removed := layerOf(t, entry{name: ".wh.data"})
	same(t, files(t, below, removed), map[string]string{"bin": "/", "bin/alias": "inner"})
	again := layerOf(t, entry{name: "data/"}, entry{name: "data/new", text: "new"})
	same(t, files(t, below, removed, again), map[string]string{
		"data": "/", "data/new": "new", "bin": "/", "bin/alias": "inner",
	})
}

// A layer that removes a directory and makes it again opaque, both, keeps
// what it puts in it alone.
func TestALayerThatRemovesADirectoryAndMakesItOpaqueKeepsOnlyItsOwn(t *testing.T) {
	both := layerOf(t, entry{name: ".wh.app"}, entry{name: "app/"}, entry{name: "app/.wh..wh..opq"},
		entry{name: "app/new.conf", text: "new"})
	same(t, files(t, appWithOldFiles(t), both), appMadeAgain)
}

// A whiteout at the root is the same whiteout written from the root, with
// "./" or without.
func TestAWhiteoutAtTheRootIsTheSameWrittenAnyWay(t *testing.T) {
	for _, way := range []string{"", "/", "./"} {
		removed := layerOf(t, entry{name: way + ".wh.app"})
		again := layerOf(t, entry{name: way + "app/"}, entry{name: way + "app/new.conf", text: "new"})
		same(t, files(t, appWithOldFiles(t), removed, again), appMadeAgain)
	}
}

// A whiteout that is itself a directory is no whiteout: it removes nothing
// of the layers below and is not made.
func TestAWhiteoutThatIsADirectoryRemovesNothing(t *testing.T) {
	below := layerOf(t, entry{name: "app/"}, entry{name: "app/a", text: "a"})
	above := layerOf(t, entry{name: "app/.wh.a/"}, entry{name: ".wh.app/"})
	same(t, files(t, below, above), map[string]string{"app": "/", "app/a": "a"})
}

// A random image of `layers` layers over a few names, directories in
// directories: each layer gives some of them, as files or directories, and
// removes some, whole directories too, its entries in a random order. With
// `asExtract`, only what mutate.Extract merges as the specification has it:
// each name keeps one kind in every layer, and no name a layer removes, nor
// any under it, is given by that layer or one above; no opaque directory.
// Without it, opaque markers too, and names given again anywhere.
func randomLayers(t *testing.T, at *rand.Rand, layers int, asExtract bool) [][]entry {
	names := []string{"a", "b", "a/c", "a/d", "a/c/e", "a/c/f", "b/g", "h"}
	isDir := map[string]bool{"a": true, "b": true, "a/c": true}
	removedAt := map[string]int{}
	var all [][]entry
	for layer := 0; layer < layers; layer++ {
		var here []entry
		given := map[string]bool{}
		for _, name := range names {
			switch at.Intn(5) {
			case 0, 1:
				dir := isDir[name]
				if !asExtract && at.Intn(4) == 0 {
					dir = !dir
				}
				given[name] = true
				if dir {
					here = append(here, entry{name: name + "/"})
				} else {
					here = append(here, entry{name: name, text: fmt.Sprintf("%s in %d", name, layer)})
				}
			case 2:
				here = append(here, entry{name: path.Join(path.Dir(name), ".wh."+path.Base(name))})
				removedAt[name] = layer
			case 3:
				if !asExtract && isDir[name] {
					here = append(here, entry{name: name + "/.wh..wh..opq"})
				}
			}
		}
		if !asExtract {
			here = extractable(model(all), here)
		}
		all = append(all, here)
	}
	if asExtract {
		// A removed name, and all under it, is given by no layer from its
		// whiteout's up; a whiteout of a name given in its own layer goes.
		for layer, here := range all {
			kept := here[:0]
			for _, e := range here {
				name := strings.TrimSuffix(e.name, "/")
				gone := false
				for removed, from := range removedAt {
					if layer >= from && (name == removed || strings.HasPrefix(name, removed+"/")) {
						gone = true
					}
				}
				if !gone || strings.Contains(path.Base(name), ".wh.") {
					kept = append(kept, e)
				}
			}
			all[layer] = kept
		}
		for removed, from := range removedAt {
			for layer := 0; layer < len(all); layer++ {
				if layer < from {
					continue
				}
				kept := all[layer][:0]
				for _, e := range all[layer] {
					if layer > from && e.name == path.Join(path.Dir(removed), ".wh."+path.Base(removed)) {
						continue
					}
					kept = append(kept, e)
				}
				all[layer] = kept
			}
		}
	}
	for _, here := range all {
		at.Shuffle(len(here), func(i, j int) { here[i], here[j] = here[j], here[i] })
	}
	return all
}

// model is what the layer.md says the disk holds: the layers applied from
// the lowest up, each first removing what its whiteouts and opaque markers
// name from what the layers below left, then putting its own entries, a
// file in a directory's place taking all under it with it.
func model(layers [][]entry) map[string]string {
	disk := map[string]string{}
	drop := func(name string, itself bool) {
		for have := range disk {
			if (itself && have == name) || strings.HasPrefix(have, name+"/") {
				delete(disk, have)
			}
		}
	}
	for _, layer := range layers {
		for _, e := range layer {
			base := path.Base(e.name)
			switch {
			case base == ".wh..wh..opq":
				drop(path.Dir(e.name), false)
			case strings.HasPrefix(base, ".wh."):
				drop(path.Join(path.Dir(e.name), base[len(".wh."):]), true)
			}
		}
		for _, e := range layer {
			if strings.HasPrefix(path.Base(e.name), ".wh.") {
				continue
			}
			if name, dir := strings.CutSuffix(e.name, "/"); dir {
				if disk[name] != "/" {
					delete(disk, name)
				}
				disk[name] = "/"
			} else {
				drop(name, true)
				disk[name] = e.text
			}
		}
	}
	return disk
}

// extractable is `here` without the entries no tar could put on a disk
// that `below` is: any under a name that is a file once `here` is put, by
// `here` itself or from below with `here` not making it a directory.
func extractable(below map[string]string, here []entry) []entry {
	given := map[string]string{}
	for _, e := range here {
		if name, dir := strings.CutSuffix(e.name, "/"); dir {
			given[name] = "/"
		} else if !strings.HasPrefix(path.Base(name), ".wh.") {
			given[name] = e.text
		}
	}
	under := func(name string) bool {
		for dir := path.Dir(name); dir != "."; dir = path.Dir(dir) {
			kind, ok := given[dir]
			if !ok {
				kind, ok = below[dir]
			}
			if ok && kind != "/" {
				return true
			}
		}
		return false
	}
	var kept []entry
	for _, e := range here {
		if !under(strings.TrimSuffix(e.name, "/")) {
			kept = append(kept, e)
		}
	}
	return kept
}

func layersOf(t *testing.T, layers [][]entry) []v1.Layer {
	var all []v1.Layer
	for _, here := range layers {
		all = append(all, layerOf(t, here...))
	}
	return all
}

// Over random images with directories in directories, whole directories
// removed and entries in any order, the merge's tar is mutate.Extract's,
// byte for byte, wherever that merges as the specification has it.
func TestOverRandomImagesWithDirectoriesTheTarIsMutateExtracts(t *testing.T) {
	at := rand.New(rand.NewSource(1))
	for round := 0; round < 400; round++ {
		layers := randomLayers(t, at, 1+at.Intn(5), true)
		img, err := mutate.AppendLayers(empty.Image, layersOf(t, layers)...)
		if err != nil {
			t.Fatal(err)
		}
		ours, err := io.ReadAll(merged(img, t.TempDir()))
		if err != nil {
			t.Fatal(err)
		}
		theirs, err := io.ReadAll(mutate.Extract(img))
		if err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(ours, theirs) {
			t.Fatalf("round %d: the merge's tar is not mutate.Extract's for %v", round, layers)
		}
	}
}

// Over random images with every shape, opaque directories and names
// removed and given again too, the disk holds what layer.md says.
func TestOverRandomImagesTheDiskHoldsWhatTheLayersSay(t *testing.T) {
	at := rand.New(rand.NewSource(2))
	for round := 0; round < 400; round++ {
		layers := randomLayers(t, at, 1+at.Intn(5), false)
		got := files(t, layersOf(t, layers)...)
		want := model(layers)
		if fmt.Sprint(got) != fmt.Sprint(want) {
			t.Fatalf("round %d: for %v\nthe disk holds %v\nnot %v", round, layers, got, want)
		}
	}
}
