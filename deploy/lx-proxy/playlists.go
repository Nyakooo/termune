package main

import (
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"
)

const (
	maxPlaylists         = 100
	maxPlaylistTracks    = 500
	maxPlaylistNameRunes = 80
	maxPlaylistDescRunes = 300
	adminSearchDefault   = 20
)

var (
	errPlaylistNotFound = errors.New("歌单不存在")
	errPlaylistInvalid  = errors.New("参数无效")
	errPlaylistConflict = errors.New("歌单冲突")
)

type playlistTrack struct {
	Platform string `json:"platform"`
	ID       string `json:"id"`
	Title    string `json:"title"`
	Artist   string `json:"artist"`
	Album    string `json:"album"`
	Duration int    `json:"duration_seconds"`
	Track    *track `json:"track,omitempty"`
}

type playlist struct {
	ID          string          `json:"id"`
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Tracks      []playlistTrack `json:"tracks"`
	CreatedAt   time.Time       `json:"created_at"`
	UpdatedAt   time.Time       `json:"updated_at"`
}

type playlistFile struct {
	Playlists []playlist `json:"playlists"`
}

type playlistStore struct {
	mu        sync.Mutex
	path      string
	playlists []playlist
}

func newPlaylistStore(dataDir string) (*playlistStore, error) {
	store := &playlistStore{
		path:      filepath.Join(dataDir, "playlists.json"),
		playlists: []playlist{},
	}
	raw, err := os.ReadFile(store.path)
	if errors.Is(err, os.ErrNotExist) {
		return store, nil
	}
	if err != nil {
		return nil, err
	}
	var file playlistFile
	if err := json.Unmarshal(raw, &file); err != nil {
		return nil, err
	}
	if file.Playlists != nil {
		for i := range file.Playlists {
			if file.Playlists[i].Tracks == nil {
				file.Playlists[i].Tracks = []playlistTrack{}
			}
		}
		store.playlists = file.Playlists
	}
	return store, nil
}

func clonePlaylist(pl playlist) playlist {
	tracks := make([]playlistTrack, len(pl.Tracks))
	for i, item := range pl.Tracks {
		if item.Track != nil {
			copied := *item.Track
			item.Track = &copied
		}
		tracks[i] = item
	}
	pl.Tracks = tracks
	return pl
}

func clonePlaylists(items []playlist) []playlist {
	out := make([]playlist, len(items))
	for i, pl := range items {
		out[i] = clonePlaylist(pl)
	}
	return out
}

func validatePlaylistMeta(name, desc string) (string, string, error) {
	name = strings.TrimSpace(name)
	desc = strings.TrimSpace(desc)
	nameLen := utf8.RuneCountInString(name)
	if nameLen < 1 || nameLen > maxPlaylistNameRunes {
		return "", "", fmt.Errorf("%w: 歌单名称需为 1-%d 个字符", errPlaylistInvalid, maxPlaylistNameRunes)
	}
	if utf8.RuneCountInString(desc) > maxPlaylistDescRunes {
		return "", "", fmt.Errorf("%w: 歌单简介不能超过 %d 个字符", errPlaylistInvalid, maxPlaylistDescRunes)
	}
	return name, desc, nil
}

func validatePlaylistTrack(item playlistTrack) (playlistTrack, error) {
	item.Platform = strings.ToLower(strings.TrimSpace(item.Platform))
	item.ID = strings.TrimSpace(item.ID)
	item.Title = strings.TrimSpace(item.Title)
	item.Artist = strings.TrimSpace(item.Artist)
	item.Album = strings.TrimSpace(item.Album)
	if item.Duration < 0 {
		item.Duration = 0
	}
	if item.Platform != "wy" && item.Platform != "kw" {
		return playlistTrack{}, fmt.Errorf("%w: platform 仅支持 wy 或 kw", errPlaylistInvalid)
	}
	if item.Title == "" {
		return playlistTrack{}, fmt.Errorf("%w: 歌曲标题不能为空", errPlaylistInvalid)
	}
	if item.ID == "" && item.Track == nil {
		return playlistTrack{}, fmt.Errorf("%w: 缺少歌曲 id 或 track 信息", errPlaylistInvalid)
	}
	if item.Track != nil {
		copied := *item.Track
		item.Track = &copied
	}
	return item, nil
}

func samePlaylistTrack(a, b playlistTrack) bool {
	if a.Platform != b.Platform {
		return false
	}
	if a.ID != "" && b.ID != "" {
		return a.ID == b.ID
	}
	if a.ID == "" && b.ID == "" {
		return strings.EqualFold(a.Title, b.Title) && strings.EqualFold(a.Artist, b.Artist)
	}
	return false
}

func (s *playlistStore) saveLocked(next []playlist) error {
	file, err := os.CreateTemp(filepath.Dir(s.path), ".playlists-")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	err = json.NewEncoder(file).Encode(playlistFile{Playlists: next})
	if err = errors.Join(err, file.Close()); err != nil {
		return err
	}
	if err := os.Rename(file.Name(), s.path); err != nil {
		return err
	}
	s.playlists = next
	return nil
}

func (s *playlistStore) indexLocked(id string) int {
	for i := range s.playlists {
		if s.playlists[i].ID == id {
			return i
		}
	}
	return -1
}

func (s *playlistStore) list() []playlist {
	s.mu.Lock()
	defer s.mu.Unlock()
	return clonePlaylists(s.playlists)
}

func (s *playlistStore) get(id string) (playlist, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	idx := s.indexLocked(id)
	if idx < 0 {
		return playlist{}, false
	}
	return clonePlaylist(s.playlists[idx]), true
}

func (s *playlistStore) create(name, desc string) (playlist, error) {
	name, desc, err := validatePlaylistMeta(name, desc)
	if err != nil {
		return playlist{}, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.playlists) >= maxPlaylists {
		return playlist{}, fmt.Errorf("%w: 最多只能创建 %d 个歌单", errPlaylistConflict, maxPlaylists)
	}
	now := time.Now().UTC()
	created := playlist{
		ID:          newTicket(),
		Name:        name,
		Description: desc,
		Tracks:      []playlistTrack{},
		CreatedAt:   now,
		UpdatedAt:   now,
	}
	next := clonePlaylists(s.playlists)
	next = append(next, created)
	if err := s.saveLocked(next); err != nil {
		return playlist{}, err
	}
	return clonePlaylist(created), nil
}

func (s *playlistStore) update(id, name, desc string) (playlist, error) {
	name, desc, err := validatePlaylistMeta(name, desc)
	if err != nil {
		return playlist{}, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	idx := s.indexLocked(id)
	if idx < 0 {
		return playlist{}, errPlaylistNotFound
	}
	next := clonePlaylists(s.playlists)
	next[idx].Name = name
	next[idx].Description = desc
	next[idx].UpdatedAt = time.Now().UTC()
	if err := s.saveLocked(next); err != nil {
		return playlist{}, err
	}
	return clonePlaylist(next[idx]), nil
}

func (s *playlistStore) delete(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	idx := s.indexLocked(id)
	if idx < 0 {
		return errPlaylistNotFound
	}
	next := make([]playlist, 0, len(s.playlists)-1)
	for i, pl := range s.playlists {
		if i != idx {
			next = append(next, clonePlaylist(pl))
		}
	}
	return s.saveLocked(next)
}

func (s *playlistStore) addTrack(id string, item playlistTrack) (playlist, error) {
	clean, err := validatePlaylistTrack(item)
	if err != nil {
		return playlist{}, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	idx := s.indexLocked(id)
	if idx < 0 {
		return playlist{}, errPlaylistNotFound
	}
	target := s.playlists[idx]
	if len(target.Tracks) >= maxPlaylistTracks {
		return playlist{}, fmt.Errorf("%w: 单个歌单最多容纳 %d 首歌曲", errPlaylistConflict, maxPlaylistTracks)
	}
	for _, existing := range target.Tracks {
		if samePlaylistTrack(existing, clean) {
			return playlist{}, fmt.Errorf("%w: 歌曲已在该歌单中", errPlaylistConflict)
		}
	}
	next := clonePlaylists(s.playlists)
	next[idx].Tracks = append(next[idx].Tracks, clean)
	next[idx].UpdatedAt = time.Now().UTC()
	if err := s.saveLocked(next); err != nil {
		return playlist{}, err
	}
	return clonePlaylist(next[idx]), nil
}

func (s *playlistStore) removeTrack(id string, index int) (playlist, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	idx := s.indexLocked(id)
	if idx < 0 {
		return playlist{}, errPlaylistNotFound
	}
	if index < 0 || index >= len(s.playlists[idx].Tracks) {
		return playlist{}, fmt.Errorf("%w: 歌曲索引超出范围", errPlaylistInvalid)
	}
	next := clonePlaylists(s.playlists)
	tracks := next[idx].Tracks
	next[idx].Tracks = append(tracks[:index], tracks[index+1:]...)
	next[idx].UpdatedAt = time.Now().UTC()
	if err := s.saveLocked(next); err != nil {
		return playlist{}, err
	}
	return clonePlaylist(next[idx]), nil
}

func (s *playlistStore) moveTrack(id string, from, to int) (playlist, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	idx := s.indexLocked(id)
	if idx < 0 {
		return playlist{}, errPlaylistNotFound
	}
	n := len(s.playlists[idx].Tracks)
	if from < 0 || from >= n || to < 0 || to >= n {
		return playlist{}, fmt.Errorf("%w: 移动位置超出范围", errPlaylistInvalid)
	}
	if from == to {
		return clonePlaylist(s.playlists[idx]), nil
	}
	next := clonePlaylists(s.playlists)
	tracks := next[idx].Tracks
	moved := tracks[from]
	if from < to {
		copy(tracks[from:to], tracks[from+1:to+1])
	} else {
		copy(tracks[to+1:from+1], tracks[to:from])
	}
	tracks[to] = moved
	next[idx].Tracks = tracks
	next[idx].UpdatedAt = time.Now().UTC()
	if err := s.saveLocked(next); err != nil {
		return playlist{}, err
	}
	return clonePlaylist(next[idx]), nil
}

type adminAPI struct {
	password string
	token    string
	session  string
	api      *api
	store    *playlistStore
}

func newAdminAPI(password, token, session string, apiHandler *api, store *playlistStore) http.Handler {
	return &adminAPI{
		password: password,
		token:    token,
		session:  session,
		api:      apiHandler,
		store:    store,
	}
}

type adminPlayResult struct {
	Platform   string `json:"platform"`
	Title      string `json:"title"`
	Artist     string `json:"artist"`
	URL        string `json:"url"`
	StreamURL  string `json:"stream_url"`
	StreamPath string `json:"stream_path"`
	ExpiresIn  int    `json:"expires_in"`
}

func (h *adminAPI) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if h.password != "" {
		cookie, err := r.Cookie("lx_admin")
		if err != nil || subtle.ConstantTimeCompare([]byte(cookie.Value), []byte(h.session)) != 1 {
			apiJSON(w, http.StatusUnauthorized, map[string]any{"error": "请先登录管理页"})
			return
		}
	}
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		if subtle.ConstantTimeCompare([]byte(r.Header.Get("X-Admin-Token")), []byte(h.token)) != 1 {
			apiJSON(w, http.StatusForbidden, map[string]any{"error": "无效的请求令牌"})
			return
		}
	}

	path := strings.TrimPrefix(r.URL.Path, "/admin/api/")
	switch {
	case path == "search":
		h.handleSearch(w, r)
	case path == "play":
		h.handlePlay(w, r)
	case path == "playlists":
		h.handlePlaylists(w, r)
	case strings.HasPrefix(path, "playlists/"):
		h.handlePlaylistItem(w, r, strings.TrimPrefix(path, "playlists/"))
	default:
		apiJSON(w, http.StatusNotFound, map[string]any{"error": "接口不存在"})
	}
}

func (h *adminAPI) handleSearch(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 GET"})
		return
	}
	values := r.URL.Query()
	term := values.Get("q")
	if strings.TrimSpace(term) == "" {
		term = values.Get("query")
	}
	limit := adminSearchDefault
	if raw := strings.TrimSpace(values.Get("limit")); raw != "" {
		parsed, err := strconv.Atoi(raw)
		if err != nil || parsed <= 0 {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "limit 必须是正整数"})
			return
		}
		limit = min(parsed, apiMaxTracks)
	}
	result, err := h.api.search(r.Context(), term, values.Get("platform"), limit)
	if err != nil {
		apiJSON(w, http.StatusBadRequest, map[string]any{"error": err.Error()})
		return
	}
	apiJSON(w, http.StatusOK, result)
}

func (h *adminAPI) handlePlay(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 POST"})
		return
	}
	var req playRequest
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&req); err != nil {
		apiJSON(w, http.StatusBadRequest, map[string]any{"error": "请求体不是有效 JSON"})
		return
	}
	result, status, err := h.api.play(r, req)
	if err != nil {
		apiJSON(w, status, map[string]any{"error": err.Error()})
		return
	}
	streamPath := ""
	if parsed, err := url.Parse(result.StreamURL); err == nil {
		streamPath = parsed.Path
	}
	apiJSON(w, http.StatusOK, adminPlayResult{
		Platform:   result.Platform,
		Title:      result.Title,
		Artist:     result.Artist,
		URL:        result.URL,
		StreamURL:  result.StreamURL,
		StreamPath: streamPath,
		ExpiresIn:  result.ExpiresIn,
	})
}

func (h *adminAPI) handlePlaylists(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet:
		apiJSON(w, http.StatusOK, map[string]any{"playlists": h.store.list()})
	case http.MethodPost:
		var body struct {
			Name        string `json:"name"`
			Description string `json:"description"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "请求体不是有效 JSON"})
			return
		}
		created, err := h.store.create(body.Name, body.Description)
		if err != nil {
			writePlaylistError(w, err)
			return
		}
		apiJSON(w, http.StatusCreated, created)
	default:
		apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "不支持的请求方法"})
	}
}

func (h *adminAPI) handlePlaylistItem(w http.ResponseWriter, r *http.Request, tail string) {
	parts := strings.Split(tail, "/")
	if len(parts) == 0 || parts[0] == "" {
		apiJSON(w, http.StatusNotFound, map[string]any{"error": "歌单不存在"})
		return
	}
	id := parts[0]

	if len(parts) == 1 {
		switch r.Method {
		case http.MethodGet:
			pl, ok := h.store.get(id)
			if !ok {
				apiJSON(w, http.StatusNotFound, map[string]any{"error": errPlaylistNotFound.Error()})
				return
			}
			apiJSON(w, http.StatusOK, pl)
		case http.MethodPut:
			var body struct {
				Name        string `json:"name"`
				Description string `json:"description"`
			}
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
				apiJSON(w, http.StatusBadRequest, map[string]any{"error": "请求体不是有效 JSON"})
				return
			}
			updated, err := h.store.update(id, body.Name, body.Description)
			if err != nil {
				writePlaylistError(w, err)
				return
			}
			apiJSON(w, http.StatusOK, updated)
		case http.MethodDelete:
			if err := h.store.delete(id); err != nil {
				writePlaylistError(w, err)
				return
			}
			apiJSON(w, http.StatusOK, map[string]any{"ok": true})
		default:
			apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "不支持的请求方法"})
		}
		return
	}

	if parts[1] != "tracks" {
		apiJSON(w, http.StatusNotFound, map[string]any{"error": "接口不存在"})
		return
	}

	if len(parts) == 2 {
		if r.Method != http.MethodPost {
			apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 POST"})
			return
		}
		var item playlistTrack
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&item); err != nil {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "请求体不是有效 JSON"})
			return
		}
		updated, err := h.store.addTrack(id, item)
		if err != nil {
			writePlaylistError(w, err)
			return
		}
		apiJSON(w, http.StatusOK, updated)
		return
	}

	if len(parts) == 3 && parts[2] == "reorder" {
		if r.Method != http.MethodPost {
			apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 POST"})
			return
		}
		var body struct {
			From int `json:"from"`
			To   int `json:"to"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "请求体不是有效 JSON"})
			return
		}
		updated, err := h.store.moveTrack(id, body.From, body.To)
		if err != nil {
			writePlaylistError(w, err)
			return
		}
		apiJSON(w, http.StatusOK, updated)
		return
	}

	if len(parts) == 3 {
		if r.Method != http.MethodDelete {
			apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 DELETE"})
			return
		}
		index, err := strconv.Atoi(parts[2])
		if err != nil {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "歌曲索引必须是整数"})
			return
		}
		updated, err := h.store.removeTrack(id, index)
		if err != nil {
			writePlaylistError(w, err)
			return
		}
		apiJSON(w, http.StatusOK, updated)
		return
	}

	apiJSON(w, http.StatusNotFound, map[string]any{"error": "接口不存在"})
}

func writePlaylistError(w http.ResponseWriter, err error) {
	status := http.StatusInternalServerError
	switch {
	case errors.Is(err, errPlaylistNotFound):
		status = http.StatusNotFound
	case errors.Is(err, errPlaylistInvalid):
		status = http.StatusBadRequest
	case errors.Is(err, errPlaylistConflict):
		status = http.StatusConflict
	}
	apiJSON(w, status, map[string]any{"error": err.Error()})
}
