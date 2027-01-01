package main

import (
	"context"
	"crypto/sha256"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/google/go-containerregistry/pkg/name"
	"github.com/google/go-containerregistry/pkg/registry"
	v1 "github.com/google/go-containerregistry/pkg/v1"
	"github.com/google/go-containerregistry/pkg/v1/empty"
	"github.com/google/go-containerregistry/pkg/v1/mutate"
	"github.com/google/go-containerregistry/pkg/v1/random"
	"github.com/google/go-containerregistry/pkg/v1/remote"
)

// closingUntil closes each connection before any answer until serving is
// set, then hands the request to next: a server that closes its first
// connections, in order, and then serves.
func closingUntil(serving *atomic.Bool, next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !serving.Load() {
			closed, _, err := w.(http.Hijacker).Hijack()
			if err == nil {
				closed.Close()
			}
			return
		}
		next.ServeHTTP(w, r)
	})
}

// trusting is a reach whose fetches trust s's certificate and dial s for
// any name, kept as the transport of a policy no other fetch has: the
// fetch goes the way every fetch does, through [reach.transport].
func trusting(t *testing.T, s *httptest.Server) *reach {
	key := "test " + t.Name() + " " + s.URL
	made := (&reach{anywhere: true}).made()
	made.TLSClientConfig = s.Client().Transport.(*http.Transport).TLSClientConfig.Clone()
	made.TLSClientConfig.ServerName = "example.com"
	at := s.Listener.Addr().String()
	made.DialContext = func(ctx context.Context, network, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, network, at)
	}
	transports.Lock()
	transports.kept[key] = made
	transports.Unlock()
	t.Cleanup(func() {
		transports.Lock()
		delete(transports.kept, key)
		transports.Unlock()
		made.CloseIdleConnections()
	})
	return &reach{key: key, anywhere: true}
}

// named is s's repository a/b, tag c, by a registry's name (not the
// loopback address, which the registry client would also ask over plain
// HTTP, as it asks no registry by name).
func named(t *testing.T, s *httptest.Server) name.Reference {
	reference, err := name.ParseReference("registry.test:" + s.URL[strings.LastIndex(s.URL, ":")+1:] + "/a/b:c")
	if err != nil {
		t.Fatal(err)
	}
	return reference
}

// pushed is a registry over TLS that holds an image at a/b:c, served
// through `around`.
func pushed(t *testing.T, around func(http.Handler) http.Handler) (*httptest.Server, *reach, name.Reference) {
	held := registry.New()
	var writing atomic.Bool
	writing.Store(true)
	s := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if writing.Load() {
			held.ServeHTTP(w, r)
			return
		}
		around(held).ServeHTTP(w, r)
	}))
	t.Cleanup(s.Close)
	r, reference := trusting(t, s), named(t, s)
	img, err := random.Image(64, 1)
	if err != nil {
		t.Fatal(err)
	}
	if err := remote.Write(reference, img, remote.WithTransport(r.transport())); err != nil {
		t.Fatal(err)
	}
	writing.Store(false)
	return s, r, reference
}

// A URL whose server closes the connection before it answers, in order,
// is asked again, and the server that then serves gives the file.
func TestAURLWhoseServerClosesBeforeItAnswersIsAskedAgain(t *testing.T) {
	var serving atomic.Bool
	s := httptest.NewTLSServer(closingUntil(&serving, http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = io.WriteString(w, "the file")
	})))
	defer s.Close()
	client := &http.Client{Transport: trusting(t, s).transport()}
	_, err := client.Get("https://files.test/the-file")
	if err == nil || !passing(unnamed(err)) {
		t.Fatalf("closed before it answered: %v is not passing", err)
	}
	serving.Store(true)
	answer, err := client.Get("https://files.test/the-file")
	if err != nil {
		t.Fatal(err)
	}
	defer answer.Body.Close()
	if body, err := io.ReadAll(answer.Body); err != nil || string(body) != "the file" {
		t.Fatalf("%q, %v", body, err)
	}
}

// A registry whose server closes its connections before it answers is
// asked again, at the HEAD and at the GET, and gives the image once it
// serves.
func TestARegistryWhoseServerClosesBeforeItAnswersIsAskedAgain(t *testing.T) {
	var serving atomic.Bool
	_, r, reference := pushed(t, func(held http.Handler) http.Handler { return closingUntil(&serving, held) })
	if _, _, _, err := headed(context.Background(), reference, "", "", r, "", ""); err == nil || !passing(err) {
		t.Errorf("the HEAD: %v is not passing", err)
	}
	if _, _, err := fetchNamed(context.Background(), reference, "", "", r, "amd64", true); err == nil || !passing(err) {
		t.Errorf("the GET: %v is not passing", err)
	}
	serving.Store(true)
	if _, _, err := fetchNamed(context.Background(), reference, "", "", r, "amd64", true); err != nil {
		t.Fatalf("once it serves: %v", err)
	}
}

// A manifest, and a config, whose body stops before its length is a cut
// connection, as a layer's is: asked again, and whole once served whole.
func TestAManifestOrConfigCutInItsBodyIsAskedAgain(t *testing.T) {
	for _, cut := range []string{"/manifests/", "/blobs/"} {
		t.Run(strings.Trim(cut, "/"), func(t *testing.T) {
			var whole atomic.Bool
			_, r, reference := pushed(t, func(held http.Handler) http.Handler {
				cutting := cutHalfWay(held, func(path string) bool { return strings.Contains(path, cut) })
				return http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
					if whole.Load() {
						held.ServeHTTP(w, q)
						return
					}
					cutting.ServeHTTP(w, q)
				})
			})
			if _, _, err := fetchNamed(context.Background(), reference, "", "", r, "amd64", true); err == nil || !passing(err) {
				t.Fatalf("cut in its body: %v is not passing", err)
			}
			whole.Store(true)
			if _, _, err := fetchNamed(context.Background(), reference, "", "", r, "amd64", true); err != nil {
				t.Fatalf("served whole: %v", err)
			}
		})
	}
}

// A certificate that is not trusted is not asked again: it cannot get
// better.
func TestACertificateNotTrustedIsNotAskedAgain(t *testing.T) {
	s := httptest.NewTLSServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}))
	defer s.Close()
	_, err := (&http.Client{Transport: (&reach{anywhere: true}).made()}).Get(s.URL)
	if err == nil || passing(unnamed(err)) {
		t.Fatalf("an untrusted certificate: %v is passing", err)
	}
}

// answering is a name server on loopback that answers every question with
// `rcode`.
func answering(t *testing.T, rcode byte) *net.Resolver {
	served, err := net.ListenPacket("udp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { served.Close() })
	go func() {
		question := make([]byte, 512)
		for {
			n, from, err := served.ReadFrom(question)
			if err != nil {
				return
			}
			answer := append([]byte(nil), question[:n]...)
			answer[2] |= 0x80
			answer[3] = 0x80 | rcode
			_, _ = served.WriteTo(answer, from)
		}
	}()
	return &net.Resolver{PreferGo: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, "udp", served.LocalAddr().String())
	}}
}

// A name server that answers it could not find out now (SERVFAIL) is asked
// again, as one that does not answer is; a name it says does not exist
// (NXDOMAIN) is no such registry or address, for good.
func TestANameServerThatCannotFindOutNowIsAskedAgainAndANameThatDoesNotExistIsNot(t *testing.T) {
	for rcode, again := range map[byte]bool{2: true, 3: false} {
		made := (&reach{anywhere: true}).made()
		made.DialContext = (&net.Dialer{Resolver: answering(t, rcode)}).DialContext
		_, err := (&http.Client{Transport: made}).Get("https://registry.test/v2/")
		if err == nil || passing(unnamed(err)) != again {
			t.Errorf("rcode %d: %v passing is %v, want %v", rcode, err, err != nil && passing(err), again)
		}
	}
}

// cutHalfWay answers as held does, but stops the body of a GET whose path
// `cuts` says half way, its full Content-Length said: a connection cut.
func cutHalfWay(held http.Handler, cuts func(path string) bool) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		if q.Method != http.MethodGet || !cuts(q.URL.Path) {
			held.ServeHTTP(w, q)
			return
		}
		answer := httptest.NewRecorder()
		held.ServeHTTP(answer, q)
		for key, values := range answer.Header() {
			w.Header()[key] = values
		}
		body := answer.Body.Bytes()
		w.Header().Set("Content-Length", strconv.Itoa(len(body)))
		w.WriteHeader(answer.Code)
		_, _ = w.Write(body[:len(body)/2])
		w.(http.Flusher).Flush()
		panic(http.ErrAbortHandler)
	})
}

// An image of many variants whose index comes whole and whose variant's
// manifest is cut in its body is asked again, as a manifest cut at the
// name is: the variant's is fetched after the name's.
func TestAVariantsManifestCutInItsBodyIsAskedAgain(t *testing.T) {
	held := registry.New()
	var writing, whole atomic.Bool
	writing.Store(true)
	s := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		if writing.Load() || whole.Load() {
			held.ServeHTTP(w, q)
			return
		}
		cutHalfWay(held, func(path string) bool { return strings.Contains(path, "/manifests/sha256:") }).ServeHTTP(w, q)
	}))
	defer s.Close()
	r, reference := trusting(t, s), named(t, s)
	img, err := random.Image(64, 1)
	if err != nil {
		t.Fatal(err)
	}
	index := mutate.AppendManifests(empty.Index, mutate.IndexAddendum{
		Add:        img,
		Descriptor: v1.Descriptor{Platform: &v1.Platform{OS: "linux", Architecture: "amd64"}},
	})
	if err := remote.WriteIndex(reference, index, remote.WithTransport(r.transport())); err != nil {
		t.Fatal(err)
	}
	writing.Store(false)
	if _, _, err := fetchNamed(context.Background(), reference, "", "", r, "amd64", true); err == nil || !passing(err) {
		t.Fatalf("the variant's manifest cut: %v is not passing", err)
	}
	whole.Store(true)
	if _, _, err := fetchNamed(context.Background(), reference, "", "", r, "amd64", true); err != nil {
		t.Fatalf("served whole: %v", err)
	}
}

// truncatedJSON is JSON that ends early, as a push broken half way leaves
// it, with the digest of those very bytes.
const truncatedJSON = `{"architecture":"amd64","os":"lin`

func digestOf(b []byte) string { return fmt.Sprintf("sha256:%x", sha256.Sum256(b)) }

// A manifest, and a config, that came whole and whose JSON ends early are
// the image's own fault: unusable at once, never asked again. Only an
// answer's body that stops before its length is a cut.
func TestAManifestOrConfigWholeButOfTruncatedJSONIsUnusable(t *testing.T) {
	config := []byte(truncatedJSON)
	whole := []byte(fmt.Sprintf(`{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{"mediaType":"application/vnd.oci.image.config.v1+json","digest":%q,"size":%d},"layers":[]}`, digestOf(config), len(config)))
	for which, manifest := range map[string][]byte{
		"manifest": []byte(`{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{"mediaType":"appl`),
		"config":   whole,
	} {
		t.Run(which, func(t *testing.T) {
			s := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
				switch {
				case q.URL.Path == "/v2/":
					w.WriteHeader(http.StatusOK)
				case strings.HasSuffix(q.URL.Path, "/manifests/c"):
					w.Header().Set("Content-Type", "application/vnd.oci.image.manifest.v1+json")
					w.Header().Set("Docker-Content-Digest", digestOf(manifest))
					w.Header().Set("Content-Length", strconv.Itoa(len(manifest)))
					if q.Method == http.MethodGet {
						_, _ = w.Write(manifest)
					}
				case strings.HasSuffix(q.URL.Path, "/blobs/"+digestOf(config)):
					w.Header().Set("Content-Length", strconv.Itoa(len(config)))
					_, _ = w.Write(config)
				default:
					http.NotFound(w, q)
				}
			}))
			defer s.Close()
			_, _, err := fetchNamed(context.Background(), named(t, s), "", "", trusting(t, s), "amd64", true)
			if err == nil || passing(err) {
				t.Fatalf("whole, of truncated JSON: %v is passing", err)
			}
		})
	}
}
