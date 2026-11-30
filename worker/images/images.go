package main

import "C"

import (
	"runtime"
	"unsafe"
)

//export virtax_images_go_version
func virtax_images_go_version(buffer *C.char, size C.size_t) C.size_t {
	written := copy(unsafe.Slice((*byte)(unsafe.Pointer(buffer)), int(size)), runtime.Version())
	return C.size_t(written)
}

func main() {}
