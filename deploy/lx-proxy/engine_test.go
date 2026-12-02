package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
)

func fixtureSource(name, handler string) string {
	return fmt.Sprintf(`/**
 * @name %s
 */
const { on, send, EVENT_NAMES } = lx;
on(EVENT_NAMES.request, %s);
send(EVENT_NAMES.inited, { sources: {
  kw: { type: 'music', actions: ['musicUrl'], qualitys: ['128k'] }
} });`, name, handler)
}

func TestBatchImportPreservesOrderAndSwitchesActiveSource(t *testing.T) {
	remote := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/first.js":
			fmt.Fprint(w, fixtureSource("第一个", `() => 'http://example.com/audio'`))
		case "/second.js":
			fmt.Fprint(w, fixtureSource("第二个", `() => 'http://example.com/audio'`))
		default:
			fmt.Fprint(w, fixtureSource("坏音源", `() => null`)+"\nthrow Error('fixture failure');")
		}
	}))
	defer remote.Close()

	dir := t.TempDir()
	server, err := newEngine(dir, "")
	if err != nil {
		t.Fatal(err)
	}
	server.client = remote.Client()
	count, failures := server.importSources(context.Background(), []string{
		remote.URL + "/first.js", remote.URL + "/bad.js", remote.URL + "/second.js",
	}, "")
	if count != 2 || len(failures) != 1 || !strings.Contains(failures[0], "fixture failure") {
		t.Fatalf("imported %d, errors %v", count, failures)
	}
	rows, revision := server.rows()
	if len(rows) != 2 || !rows[0].Active || rows[1].Name != "第二个" {
		t.Fatalf("wrong source order or active state: %+v", rows)
	}
	if err := server.editSource(context.Background(), "enable", 1, revision); err != nil {
		t.Fatal(err)
	}
	restarted, err := newEngine(dir, "")
	if err != nil {
		t.Fatal(err)
	}
	active, ok := restarted.active()
	if !ok || active.Name != "第二个" {
		t.Fatalf("active source was not persisted: %q", active.Name)
	}
}

func TestAdminPostRedirectsToGetAndShowsResultOnce(t *testing.T) {
	cloud, err := newEngine(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	b := bandwidth{kbps: 1000}
	admin := b.admin("", "test-token", "", cloud)
	form := url.Values{
		"action": {"import"},
		"token":  {"test-token"},
		"script": {fixtureSource("Example", "() => null")},
	}
	post := httptest.NewRequest(http.MethodPost, "/", strings.NewReader(form.Encode()))
	post.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	response := httptest.NewRecorder()
	admin(response, post)
	location := response.Header().Get("Location")
	if response.Code != http.StatusSeeOther || !strings.HasPrefix(location, "/?result=") {
		t.Fatalf("POST returned %d to %q", response.Code, location)
	}
	for _, showResult := range []bool{true, false} {
		response = httptest.NewRecorder()
		admin(response, httptest.NewRequest(http.MethodGet, location, nil))
		if response.Code != http.StatusOK || strings.Contains(response.Body.String(), "Sources imported: 1") != showResult {
			t.Fatalf("unexpected GET response, expected result=%t, status=%d", showResult, response.Code)
		}
	}
	if rows, _ := cloud.rows(); len(rows) != 1 {
		t.Fatalf("GET changed the imported list: %+v", rows)
	}
}

func TestDuplicateImportsSkipExistingAndBatchCopies(t *testing.T) {
	var initializations atomic.Int32
	script := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		initializations.Add(1)
		fmt.Fprint(w, "ok")
	}))
	defer script.Close()
	code := fixtureSource("Example", "() => null") +
		fmt.Sprintf("\nlx.request(%q, {}, () => {});", script.URL)
	remote := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/new.js" {
			fmt.Fprint(w, fixtureSource("Example", "() => 'http://example.com/new'"))
			return
		}
		fmt.Fprint(w, code)
	}))
	defer remote.Close()
	server, err := newEngine(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	server.client = remote.Client()
	server.script = script.Client()
	ctx := context.Background()
	count, failures := server.importSources(ctx, []string{remote.URL + "/first.js", remote.URL + "/copy.js"}, "")
	if count != 1 || len(failures) != 1 || !strings.Contains(failures[0], errDuplicateSource.Error()) {
		t.Fatalf("imported %d, errors %v", count, failures)
	}
	if count := initializations.Load(); count != 1 {
		t.Fatalf("duplicate script initialized %d times", count)
	}
	_, revision := server.rows()

	count, failures = server.importSources(ctx, []string{remote.URL + "/first.js#copy"}, "\ufeff"+strings.ReplaceAll(code, "\n", "\r\n"))
	if count != 0 || len(failures) != 2 {
		t.Fatalf("imported %d, errors %v", count, failures)
	}
	for _, failure := range failures {
		if !strings.Contains(failure, errDuplicateSource.Error()) {
			t.Fatalf("expected duplicate notice, got %q", failure)
		}
	}
	if rows, current := server.rows(); len(rows) != 1 || !rows[0].Active || current != revision {
		t.Fatalf("duplicate changed persisted source state: %+v", rows)
	}

	count, failures = server.importSources(ctx, []string{remote.URL + "/first.js", remote.URL + "/new.js"}, "")
	if count != 1 || len(failures) != 1 {
		t.Fatalf("distinct code with the same name: imported %d, errors %v", count, failures)
	}
}

func TestStaleRowsCannotModifyShiftedSource(t *testing.T) {
	server, err := newEngine(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"第一项", "第二项"} {
		if count, failures := server.importSources(context.Background(), nil, fixtureSource(name, "() => null")); count != 1 {
			t.Fatalf("import %s: %v", name, failures)
		}
	}
	_, revision := server.rows()
	if err := server.editSource(context.Background(), "delete", 0, revision); err != nil {
		t.Fatal(err)
	}
	for _, action := range []string{"enable", "delete"} {
		if err := server.editSource(context.Background(), action, 0, revision); err != errStaleSources {
			t.Fatalf("stale %s returned %v", action, err)
		}
	}
	rows, _ := server.rows()
	if len(rows) != 1 || rows[0].Name != "第二项" || rows[0].Active {
		t.Fatalf("remaining row changed: %+v", rows)
	}
}

func TestAsyncSourceStreamingUsesCloudRanges(t *testing.T) {
	const audio = "ID3synthetic-audio-bytes"
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/resolve":
			w.Header().Set("Content-Type", "application/json")
			fmt.Fprintf(w, `{"url":"http://%s/redirect"}`, r.Host)
		case "/redirect":
			http.Redirect(w, r, "/audio", http.StatusFound)
		case "/audio":
			raw := strings.TrimSuffix(strings.TrimPrefix(r.Header.Get("Range"), "bytes="), "-")
			start, err := strconv.Atoi(raw)
			if err != nil || start < 0 || start >= len(audio) {
				http.Error(w, "bad range", 416)
				return
			}
			w.Header().Set("Content-Type", "audio/mpeg")
			w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, len(audio)-1, len(audio)))
			w.Header().Set("Content-Length", strconv.Itoa(len(audio)-start))
			w.WriteHeader(206)
			fmt.Fprint(w, audio[start:])
		default:
			http.NotFound(w, r)
		}
	}))
	defer upstream.Close()
	dir := t.TempDir()
	engine, err := newEngine(dir, "")
	if err != nil {
		t.Fatal(err)
	}
	engine.script, engine.audio = upstream.Client(), upstream.Client()
	code := fixtureSource("异步音源", fmt.Sprintf(`async ({info}) => {
	  if (info.musicInfo.songmid !== '42' || info.musicInfo._termune_lx_signature) throw Error('invalid metadata');
	  return new Promise((resolve, reject) => {
	    lx.request(%q, {}, (err, response, body) => {
	      if (err) reject(err);
	      else resolve(body.url);
	    });
	  });
	}`, upstream.URL+"/resolve"))
	if count, failures := engine.importSources(context.Background(), nil, code); count != 1 {
		t.Fatalf("imported %d, errors %v", count, failures)
	}
	songs := engine.sign([]track{{Platform: "kw", Title: "fixture", Info: `{"songmid":"42"}`}})
	cloud := httptest.NewServer(engine)
	defer cloud.Close()
	data, err := json.Marshal(cloudCall{Operation: "play", Track: songs[0]})
	if err != nil {
		t.Fatal(err)
	}
	result, err := cloud.Client().Post(cloud.URL+"/api/lx", "application/json", strings.NewReader(string(data)))
	if err != nil {
		t.Fatal(err)
	}
	var key string
	err = json.NewDecoder(result.Body).Decode(&key)
	result.Body.Close()
	if err != nil || result.StatusCode != 200 || len(key) != 32 {
		t.Fatalf("invalid playback ticket: %q, %v", key, err)
	}
	for _, start := range []int{0, 9} {
		request, err := http.NewRequest(http.MethodGet, cloud.URL+"/api/lx/audio/"+key, nil)
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Range", fmt.Sprintf("bytes=%d-", start))
		result, err := cloud.Client().Do(request)
		if err != nil {
			t.Fatal(err)
		}
		body, err := io.ReadAll(result.Body)
		result.Body.Close()
		if err != nil || result.StatusCode != 206 || string(body) != audio[start:] || result.Header.Get("Cache-Control") != "no-store" {
			t.Fatalf("range %d: %d %q, %v", start, result.StatusCode, body, err)
		}
	}
	files, _ := os.ReadDir(dir)
	if len(files) != 2 || files[0].Name() != "sources.json" || files[1].Name() != "track-key" {
		t.Fatalf("unexpected cloud files: %v", files)
	}
}

type sodaFixtureTransport func(*http.Request) (*http.Response, error)

func (f sodaFixtureTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	return f(r)
}

func TestCloudSodaRoutes(t *testing.T) {
	for _, tc := range []struct {
		request, path, body, response string
	}{
		{`{"operation":"soda_playlists","channel":14}`, "/luna/discover/mix", `{"block_type":"discover_playlist","count":20,"sub_channel_id":14}`, `{"inner_block":[]}`},
		{`{"operation":"soda_playlist","playlist_id":"7099313141142439950","cursor":"30"}`, "/luna/playlist/detail", `{"count":30,"cursor":"30","playlist_id":"7099313141142439950"}`, `{"media_resources":[],"has_more":false}`},
		{`{"operation":"soda_playlist","playlist_id":"bad/id","cursor":""}`, "", "", ""},
	} {
		server := &engine{client: &http.Client{Transport: sodaFixtureTransport(func(r *http.Request) (*http.Response, error) {
			if tc.path == "" || r.Method != http.MethodPost || r.URL.String() != "https://beta-luna.douyin.com"+tc.path {
				t.Fatalf("unexpected upstream request: %s %s", r.Method, r.URL)
			}
			body, err := io.ReadAll(r.Body)
			if err != nil || string(body) != tc.body {
				t.Fatalf("upstream body: %s, error: %v", body, err)
			}
			return &http.Response{StatusCode: 200, Body: io.NopCloser(strings.NewReader(tc.response))}, nil
		})}}
		result := httptest.NewRecorder()
		server.ServeHTTP(result, httptest.NewRequest(http.MethodPost, "/api/lx", strings.NewReader(tc.request)))
		if tc.path == "" {
			if result.Code != http.StatusBadRequest {
				t.Fatalf("invalid playlist ID returned %d", result.Code)
			}
		} else if result.Code != http.StatusOK || strings.TrimSpace(result.Body.String()) != tc.response {
			t.Fatalf("cloud response: %d %s", result.Code, result.Body.String())
		}
	}
}
