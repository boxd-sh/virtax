package main

/*
#include <stdint.h>
#include <stdlib.h>

typedef int (*virtax_images_write)(void *context, uint64_t offset, const uint8_t *bytes, size_t length);

static int virtax_images_call(virtax_images_write write, void *context, uint64_t offset, const uint8_t *bytes, size_t length) {
	return write(context, offset, bytes, length);
}
*/
import "C"

import (
	"archive/tar"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"runtime"
	"strings"
	"unsafe"

	"github.com/boxd-sh/tar2ext4/ext4/tar2ext4"
	"github.com/google/go-containerregistry/pkg/authn"
	"github.com/google/go-containerregistry/pkg/name"
	v1 "github.com/google/go-containerregistry/pkg/v1"
	"github.com/google/go-containerregistry/pkg/v1/mutate"
	"github.com/google/go-containerregistry/pkg/v1/remote"
)

const (
	done     C.int = 0
	unusable C.int = 1
	refused  C.int = 2
)

var errRefused = errors.New("the sink refused a write")

type sink struct {
	write   C.virtax_images_write
	context unsafe.Pointer
	at      int64
	end     int64
	refused bool
}

func (s *sink) Write(b []byte) (int, error) {
	if len(b) == 0 {
		return 0, nil
	}
	if s.refused || C.virtax_images_call(s.write, s.context, C.uint64_t(s.at), (*C.uint8_t)(unsafe.Pointer(&b[0])), C.size_t(len(b))) != 0 {
		s.refused = true
		return 0, errRefused
	}
	s.at += int64(len(b))
	s.end = max(s.end, s.at)
	return len(b), nil
}

func (s *sink) Seek(offset int64, whence int) (int64, error) {
	switch whence {
	case io.SeekStart:
	case io.SeekCurrent:
		offset += s.at
	case io.SeekEnd:
		offset += s.end
	default:
		return s.at, fmt.Errorf("seek whence %d", whence)
	}
	if offset < 0 {
		return s.at, fmt.Errorf("seek to %d", offset)
	}
	s.at = offset
	return s.at, nil
}

func (s *sink) Read([]byte) (int, error) {
	return 0, errors.New("the sink cannot be read")
}

func (s *sink) failed(err error, reason **C.char) C.int {
	if s.refused {
		*reason = C.CString(errRefused.Error())
		return refused
	}
	*reason = C.CString(err.Error())
	return unusable
}

type watched struct {
	from io.Reader
	err  error
}

func (w *watched) Read(b []byte) (int, error) {
	n, err := w.from.Read(b)
	if err != nil && !errors.Is(err, io.EOF) && w.err == nil {
		w.err = err
	}
	return n, err
}

type says struct {
	Command []string          `json:"command"`
	Args    []string          `json:"args"`
	Env     map[string]string `json:"env"`
	Workdir string            `json:"workdir"`
	User    string            `json:"user"`
}

func fileSystem(from io.Reader, into *sink) error {
	return tar2ext4.ConvertTarToExt4(from, into, tar2ext4.MaximumDiskSize(-1))
}

func fetch(image, username, password string) (v1.Image, error) {
	reference, err := name.ParseReference(image)
	if err != nil {
		return nil, err
	}
	auth := authn.Anonymous
	if username != "" || password != "" {
		auth = &authn.Basic{Username: username, Password: password}
	}
	return remote.Image(reference,
		remote.WithAuth(auth),
		remote.WithPlatform(v1.Platform{OS: "linux", Architecture: runtime.GOARCH}),
	)
}

func said(img v1.Image) ([]byte, error) {
	file, err := img.ConfigFile()
	if err != nil {
		return nil, err
	}
	config := file.Config
	env := make(map[string]string, len(config.Env))
	for _, pair := range config.Env {
		key, value, _ := strings.Cut(pair, "=")
		env[key] = value
	}
	return json.Marshal(says{
		Command: append([]string{}, config.Entrypoint...),
		Args:    append([]string{}, config.Cmd...),
		Env:     env,
		Workdir: config.WorkingDir,
		User:    config.User,
	})
}

//export virtax_images_from_image
func virtax_images_from_image(image, username, password *C.char, write C.virtax_images_write, context unsafe.Pointer, size *C.uint64_t, saysJSON, reason **C.char) C.int {
	into := &sink{write: write, context: context}
	img, err := fetch(C.GoString(image), C.GoString(username), C.GoString(password))
	if err != nil {
		return into.failed(err, reason)
	}
	text, err := said(img)
	if err != nil {
		return into.failed(err, reason)
	}
	files := mutate.Extract(img)
	defer files.Close()
	from := &watched{from: files}
	if err := fileSystem(from, into); err != nil {
		if from.err != nil && !into.refused {
			err = from.err
		}
		return into.failed(err, reason)
	}
	*size = C.uint64_t(into.end)
	*saysJSON = C.CString(string(text))
	return done
}

//export virtax_images_empty
func virtax_images_empty(write C.virtax_images_write, context unsafe.Pointer, size *C.uint64_t, reason **C.char) C.int {
	into := &sink{write: write, context: context}
	var nothing bytes.Buffer
	if err := tar.NewWriter(&nothing).Close(); err != nil {
		return into.failed(err, reason)
	}
	if err := fileSystem(&nothing, into); err != nil {
		return into.failed(err, reason)
	}
	*size = C.uint64_t(into.end)
	return done
}

//export virtax_images_from_url
func virtax_images_from_url(url *C.char, write C.virtax_images_write, context unsafe.Pointer, size *C.uint64_t, reason **C.char) C.int {
	into := &sink{write: write, context: context}
	answer, err := http.Get(C.GoString(url))
	if err != nil {
		return into.failed(err, reason)
	}
	defer answer.Body.Close()
	if answer.StatusCode != http.StatusOK {
		return into.failed(fmt.Errorf("the server answered %s", answer.Status), reason)
	}
	if _, err := io.CopyBuffer(into, answer.Body, make([]byte, 1<<20)); err != nil {
		return into.failed(err, reason)
	}
	*size = C.uint64_t(into.end)
	return done
}

//export virtax_images_free
func virtax_images_free(text *C.char) {
	C.free(unsafe.Pointer(text))
}

//export virtax_images_go_version
func virtax_images_go_version(buffer *C.char, size C.size_t) C.size_t {
	written := copy(unsafe.Slice((*byte)(unsafe.Pointer(buffer)), int(size)), runtime.Version())
	return C.size_t(written)
}

func main() {}
