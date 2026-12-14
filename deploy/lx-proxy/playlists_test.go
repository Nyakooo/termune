package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

func TestPlaylistStoreCRUDAndPersistence(t *testing.T) {
	dir := t.TempDir()
	store, err := newPlaylistStore(dir)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(dir, "playlists.json")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("expected lazy write without creating playlists.json, stat err=%v", err)
	}
	if got := store.list(); len(got) != 0 {
		t.Fatalf("expected empty list, got %d", len(got))
	}

	pl, err := store.create("  工作专注  ", "  写代码时听  ")
	if err != nil {
		t.Fatal(err)
	}
	if pl.Name != "工作专注" || pl.Description != "写代码时听" || pl.ID == "" {
		t.Fatalf("unexpected created playlist: %+v", pl)
	}

	updated, err := store.update(pl.ID, "夜间专注", "安静曲目")
	if err != nil {
		t.Fatal(err)
	}
	if updated.Name != "夜间专注" || updated.Description != "安静曲目" {
		t.Fatalf("unexpected updated playlist: %+v", updated)
	}

	t1 := playlistTrack{Platform: "wy", ID: "1001", Title: "示例歌曲一", Artist: "张三", Album: "专辑一", Duration: 210}
	t2 := playlistTrack{Platform: "kw", ID: "2002", Title: "示例歌曲二", Artist: "李四", Album: "专辑二", Duration: 185}
	t3 := playlistTrack{Platform: "wy", Title: "无编号曲目", Artist: "王五", Track: &track{Platform: "wy", Title: "无编号曲目", Artist: "王五", Info: "{}"}}

	for _, item := range []playlistTrack{t1, t2, t3} {
		updated, err = store.addTrack(pl.ID, item)
		if err != nil {
			t.Fatalf("add track %s: %v", item.Title, err)
		}
	}
	if len(updated.Tracks) != 3 {
		t.Fatalf("expected 3 tracks, got %d", len(updated.Tracks))
	}

	// Duplicate by platform + id
	if _, err := store.addTrack(pl.ID, playlistTrack{Platform: "wy", ID: "1001", Title: "同名不同字", Artist: "其他人"}); !errors.Is(err, errPlaylistConflict) {
		t.Fatalf("expected conflict for duplicate id, got %v", err)
	}
	// Duplicate by platform + title + artist when id is empty
	if _, err := store.addTrack(pl.ID, playlistTrack{Platform: "wy", Title: "无编号曲目", Artist: "王五", Track: &track{Platform: "wy", Info: "{}"}}); !errors.Is(err, errPlaylistConflict) {
		t.Fatalf("expected conflict for duplicate title+artist, got %v", err)
	}

	// Reorder: move index 2 -> 0
	updated, err = store.moveTrack(pl.ID, 2, 0)
	if err != nil {
		t.Fatal(err)
	}
	if updated.Tracks[0].Title != "无编号曲目" || updated.Tracks[1].ID != "1001" || updated.Tracks[2].ID != "2002" {
		t.Fatalf("unexpected order after move 2->0: %+v", updated.Tracks)
	}

	// Reorder: move index 0 -> 2
	updated, err = store.moveTrack(pl.ID, 0, 2)
	if err != nil {
		t.Fatal(err)
	}
	if updated.Tracks[0].ID != "1001" || updated.Tracks[1].ID != "2002" || updated.Tracks[2].Title != "无编号曲目" {
		t.Fatalf("unexpected order after move 0->2: %+v", updated.Tracks)
	}

	// Reload from disk
	reloaded, err := newPlaylistStore(dir)
	if err != nil {
		t.Fatal(err)
	}
	got, ok := reloaded.get(pl.ID)
	if !ok || got.Name != "夜间专注" || len(got.Tracks) != 3 || got.Tracks[1].ID != "2002" {
		t.Fatalf("reloaded playlist mismatch: ok=%v, got=%+v", ok, got)
	}

	// Remove track
	updated, err = reloaded.removeTrack(pl.ID, 1)
	if err != nil {
		t.Fatal(err)
	}
	if len(updated.Tracks) != 2 || updated.Tracks[1].Title != "无编号曲目" {
		t.Fatalf("unexpected tracks after remove: %+v", updated.Tracks)
	}

	// Delete playlist
	if err := reloaded.delete(pl.ID); err != nil {
		t.Fatal(err)
	}
	if len(reloaded.list()) != 0 {
		t.Fatalf("expected empty list after delete")
	}
}

func TestPlaylistStoreValidation(t *testing.T) {
	store, err := newPlaylistStore(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.create("   ", ""); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid for empty name, got %v", err)
	}
	if _, err := store.create(strings.Repeat("歌", 81), ""); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid for >80 rune name, got %v", err)
	}
	if _, err := store.create("有效歌单", strings.Repeat("字", 301)); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid for >300 rune description, got %v", err)
	}
	pl, err := store.create("有效歌单", "")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.addTrack(pl.ID, playlistTrack{Platform: "qq", ID: "1", Title: "测试"}); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid platform error, got %v", err)
	}
	if _, err := store.addTrack(pl.ID, playlistTrack{Platform: "wy", ID: "1", Title: "   "}); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid empty title error, got %v", err)
	}
	if _, err := store.addTrack(pl.ID, playlistTrack{Platform: "wy", Title: "无ID无Track"}); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid missing id/track error, got %v", err)
	}
	if _, err := store.removeTrack(pl.ID, 0); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid index error, got %v", err)
	}
	if _, err := store.moveTrack(pl.ID, 0, 1); !errors.Is(err, errPlaylistInvalid) {
		t.Fatalf("expected invalid move error, got %v", err)
	}
}

func TestAdminAPIAuthCSRFPlaylistsAndPlay(t *testing.T) {
	const audio = "ID3admin-play-stream-bytes"
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/audio":
			raw := strings.TrimSuffix(strings.TrimPrefix(r.Header.Get("Range"), "bytes="), "-")
			start, err := strconv.Atoi(raw)
			if err != nil || start < 0 || start >= len(audio) {
				http.Error(w, "bad range", http.StatusRequestedRangeNotSatisfiable)
				return
			}
			w.Header().Set("Content-Type", "audio/mpeg")
			w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, len(audio)-1, len(audio)))
			w.Header().Set("Content-Length", strconv.Itoa(len(audio)-start))
			w.WriteHeader(http.StatusPartialContent)
			fmt.Fprint(w, audio[start:])
		default:
			http.NotFound(w, r)
		}
	}))
	defer upstream.Close()

	dir := t.TempDir()
	cloud, err := newEngine(dir, "api-secret")
	if err != nil {
		t.Fatal(err)
	}
	cloud.script, cloud.audio = upstream.Client(), upstream.Client()
	code := fixtureSource("测试音源", fmt.Sprintf(`() => %q`, upstream.URL+"/audio"))
	if count, failures := cloud.importSources(context.Background(), nil, code); count != 1 {
		t.Fatalf("import fixture source: %v", failures)
	}

	store, err := newPlaylistStore(dir)
	if err != nil {
		t.Fatal(err)
	}
	apiHandler := newAPI(cloud, "api-secret")
	b := bandwidth{kbps: 1000}
	const (
		pass    = "admin-pass"
		token   = "csrf-token-123"
		session = "session-val-456"
	)
	p := proxy{
		admin:    b.admin(pass, token, session, cloud),
		adminAPI: newAdminAPI(pass, token, session, apiHandler, store),
		cloud:    cloud,
		api:      apiHandler,
	}

	doReq := func(method, target string, body any, withCookie, withToken bool) *httptest.ResponseRecorder {
		var reader io.Reader
		if body != nil {
			raw, err := json.Marshal(body)
			if err != nil {
				t.Fatal(err)
			}
			reader = bytes.NewReader(raw)
		}
		req := httptest.NewRequest(method, target, reader)
		if body != nil {
			req.Header.Set("Content-Type", "application/json")
		}
		if withCookie {
			req.AddCookie(&http.Cookie{Name: "lx_admin", Value: session})
		}
		if withToken {
			req.Header.Set("X-Admin-Token", token)
		}
		rec := httptest.NewRecorder()
		p.ServeHTTP(rec, req)
		return rec
	}

	// 1. Unauthenticated request returns 401 JSON
	rec := doReq(http.MethodGet, "/admin/api/playlists", nil, false, false)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("expected 401 without cookie, got %d: %s", rec.Code, rec.Body.String())
	}

	// 2. Authenticated GET succeeds
	rec = doReq(http.MethodGet, "/admin/api/playlists", nil, true, false)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 with cookie, got %d: %s", rec.Code, rec.Body.String())
	}

	// 3. Mutating request without CSRF token returns 403
	rec = doReq(http.MethodPost, "/admin/api/playlists", map[string]string{"name": "测试歌单"}, true, false)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403 without CSRF token, got %d: %s", rec.Code, rec.Body.String())
	}

	// 4. Create playlist
	rec = doReq(http.MethodPost, "/admin/api/playlists", map[string]string{"name": "示例歌单", "description": "描述"}, true, true)
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 on create, got %d: %s", rec.Code, rec.Body.String())
	}
	var created playlist
	if err := json.NewDecoder(rec.Body).Decode(&created); err != nil {
		t.Fatal(err)
	}
	if created.ID == "" || created.Name != "示例歌单" {
		t.Fatalf("unexpected created payload: %+v", created)
	}

	// 5. Update playlist
	rec = doReq(http.MethodPut, "/admin/api/playlists/"+created.ID, map[string]string{"name": "改名歌单", "description": "新描述"}, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on update, got %d: %s", rec.Code, rec.Body.String())
	}

	// 6. Add two tracks & test duplicate conflict
	rec = doReq(http.MethodPost, "/admin/api/playlists/"+created.ID+"/tracks", playlistTrack{Platform: "kw", ID: "42", Title: "示例曲一", Artist: "张三"}, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on add track 1, got %d: %s", rec.Code, rec.Body.String())
	}
	rec = doReq(http.MethodPost, "/admin/api/playlists/"+created.ID+"/tracks", playlistTrack{Platform: "kw", ID: "42", Title: "示例曲一", Artist: "张三"}, true, true)
	if rec.Code != http.StatusConflict {
		t.Fatalf("expected 409 on duplicate track, got %d: %s", rec.Code, rec.Body.String())
	}
	rec = doReq(http.MethodPost, "/admin/api/playlists/"+created.ID+"/tracks", playlistTrack{Platform: "kw", ID: "43", Title: "示例曲二", Artist: "李四"}, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on add track 2, got %d: %s", rec.Code, rec.Body.String())
	}

	// 7. Reorder tracks
	rec = doReq(http.MethodPost, "/admin/api/playlists/"+created.ID+"/tracks/reorder", map[string]int{"from": 1, "to": 0}, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on reorder, got %d: %s", rec.Code, rec.Body.String())
	}
	var reordered playlist
	if err := json.NewDecoder(rec.Body).Decode(&reordered); err != nil {
		t.Fatal(err)
	}
	if len(reordered.Tracks) != 2 || reordered.Tracks[0].ID != "43" {
		t.Fatalf("unexpected reordered tracks: %+v", reordered.Tracks)
	}

	// 8. Remove track & delete playlist
	rec = doReq(http.MethodDelete, "/admin/api/playlists/"+created.ID+"/tracks/0", nil, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on remove track, got %d: %s", rec.Code, rec.Body.String())
	}
	rec = doReq(http.MethodDelete, "/admin/api/playlists/"+created.ID, nil, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on delete playlist, got %d: %s", rec.Code, rec.Body.String())
	}

	// 9. POST /admin/api/play + stream ticket verification
	rec = doReq(http.MethodPost, "/admin/api/play", playRequest{Platform: "kw", ID: "42"}, true, true)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 on play, got %d: %s", rec.Code, rec.Body.String())
	}
	var played adminPlayResult
	if err := json.NewDecoder(rec.Body).Decode(&played); err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(played.StreamPath, "/api/v1/stream/") || played.ExpiresIn <= 0 {
		t.Fatalf("unexpected play response: %+v", played)
	}
	streamReq := httptest.NewRequest(http.MethodGet, played.StreamPath, nil)
	streamReq.Header.Set("Range", "bytes=3-")
	streamRec := httptest.NewRecorder()
	p.ServeHTTP(streamRec, streamReq)
	if streamRec.Code != http.StatusPartialContent || streamRec.Body.String() != audio[3:] {
		t.Fatalf("unexpected stream response: %d %q", streamRec.Code, streamRec.Body.String())
	}
}

func TestAdminPageRendersMusicTabsPlayerAndChevron(t *testing.T) {
	cloud, err := newEngine(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	b := bandwidth{kbps: 1000}
	admin := b.admin("", "test-token", "", cloud)

	rec := httptest.NewRecorder()
	admin(rec, httptest.NewRequest(http.MethodGet, "/", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("GET / returned %d", rec.Code)
	}
	html := rec.Body.String()
	for _, want := range []string{
		`id="tab-music"`,
		`id="tab-admin"`,
		`音乐与歌单`,
		`代理管理`,
		`id="audio-player"`,
		`class="player-dock"`,
		`class="connect-chevron"`,
		`<polyline points="6 9 12 15 18 9"></polyline>`,
	} {
		if !strings.Contains(html, want) {
			t.Errorf("GET / HTML missing expected fragment %q", want)
		}
	}
	if strings.Contains(html, `summary::after`) {
		t.Errorf("GET / HTML still contains legacy +/- summary::after rule")
	}

	// Verify POST / redirect preserves result and sets data-has-admin-notice="1"
	form := url.Values{
		"action": {"import"},
		"token":  {"test-token"},
		"script": {fixtureSource("示例音源", "() => null")},
	}
	post := httptest.NewRequest(http.MethodPost, "/", strings.NewReader(form.Encode()))
	post.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	postRec := httptest.NewRecorder()
	admin(postRec, post)
	loc := postRec.Header().Get("Location")
	if postRec.Code != http.StatusSeeOther || !strings.HasPrefix(loc, "/?result=") {
		t.Fatalf("POST / returned %d to %q", postRec.Code, loc)
	}
	getRec := httptest.NewRecorder()
	admin(getRec, httptest.NewRequest(http.MethodGet, loc, nil))
	if getRec.Code != http.StatusOK || !strings.Contains(getRec.Body.String(), `data-has-admin-notice="1"`) {
		t.Fatalf("redirected GET / missing admin notice marker")
	}
}
