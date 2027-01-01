package main

import (
	"context"
	"io"
	"net/http"
	"slices"
	"strings"
	"sync"

	v1 "github.com/google/go-containerregistry/pkg/v1"
)

// ends notes which blobs' answers ended as their own framing says an answer
// is whole: read to their Content-Length, or to their last chunk. Such an
// answer under the size a manifest gives the blob is the blob's own end,
// which asking again cannot mend; one that has neither ends only as its
// connection closes, and cannot be told from a cut.
type ends struct {
	mu    sync.Mutex
	whole map[string]bool
}

func (e *ends) note(blob string) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.whole == nil {
		e.whole = map[string]bool{}
	}
	e.whole[blob] = true
}

// endedWhole says whether the answer for blob, as its digest names it,
// ended as its framing says an answer is whole.
func (e *ends) endedWhole(blob string) bool {
	if e == nil {
		return false
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.whole[blob]
}

type endsKey struct{}

// withEnds is ctx carrying e: what [notingEnds] notes into.
func withEnds(ctx context.Context, e *ends) context.Context {
	return context.WithValue(ctx, endsKey{}, e)
}

// notingEnds is a transport that notes, into the ends its request's context
// carries, a blob's 200 answer that ended whole by its own framing; a request
// whose context carries none, or that is for no blob, goes as it would.
type notingEnds struct{ inner http.RoundTripper }

func (n notingEnds) RoundTrip(request *http.Request) (*http.Response, error) {
	response, err := n.inner.RoundTrip(request)
	if err != nil || response == nil || response.Body == nil {
		return response, err
	}
	noted, ok := request.Context().Value(endsKey{}).(*ends)
	if !ok {
		return response, err
	}
	blob := blobOf(request)
	framed := response.ContentLength >= 0 || slices.Contains(response.TransferEncoding, "chunked")
	// Only the answer that carries the blob: a redirect's own body, which
	// the client reads to its end before it follows it, is no blob's.
	if blob == "" || !framed || response.StatusCode != http.StatusOK {
		return response, err
	}
	response.Body = &endNoting{ReadCloser: response.Body, blob: blob, ends: noted}
	return response, err
}

// blobOf is the digest of the blob request asks for, as the registry's own
// path names it (/v2/<name>/blobs/<algorithm>:<hex>): for a request a
// redirect made, the path of the first request of its chain, never a
// store's own (distribution's stores lay theirs out as
// /docker/registry/v2/blobs/sha256/ab/<hex>/data). None when that request
// asks for no blob, or names no digest that parses.
func blobOf(request *http.Request) string {
	first := request
	for first.Response != nil && first.Response.Request != nil {
		first = first.Response.Request
	}
	if first.URL == nil {
		return ""
	}
	at := strings.LastIndex(first.URL.Path, "/blobs/")
	if at < 0 {
		return ""
	}
	digest, err := v1.NewHash(first.URL.Path[at+len("/blobs/"):])
	if err != nil {
		return ""
	}
	return digest.String()
}

type endNoting struct {
	io.ReadCloser
	blob string
	ends *ends
}

func (e *endNoting) Read(b []byte) (int, error) {
	n, err := e.ReadCloser.Read(b)
	if err == io.EOF {
		e.ends.note(e.blob)
	}
	return n, err
}

// sayingCuts is a transport whose answers' bodies say an end before their
// length as [cutShort]: the HTTP client's io.ErrUnexpectedEOF for a body
// shorter than its Content-Length is a cut connection, which asking again
// may mend. JSON the registry client parses from a body that came whole,
// and that ends early, gives io.ErrUnexpectedEOF too, bare: the image's
// own fault, which cannot get better. The cut still is io.ErrUnexpectedEOF
// to errors.Is, so the registry client asks again as it would.
type sayingCuts struct{ inner http.RoundTripper }

func (s sayingCuts) RoundTrip(request *http.Request) (*http.Response, error) {
	response, err := s.inner.RoundTrip(request)
	if err != nil || response == nil || response.Body == nil {
		return response, err
	}
	response.Body = &cutSaying{ReadCloser: response.Body}
	return response, err
}

type cutSaying struct{ io.ReadCloser }

func (c *cutSaying) Read(b []byte) (int, error) {
	n, err := c.ReadCloser.Read(b)
	if err == io.ErrUnexpectedEOF {
		return n, &cutShort{err}
	}
	return n, err
}
