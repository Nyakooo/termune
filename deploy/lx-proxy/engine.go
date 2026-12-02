package main

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/md5"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	_ "embed"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/dop251/goja"
)

//go:embed bridge.js
var bridgeScript string

const scriptLimit = 1 << 20
const sourceLimit = 32
const signatureKey = "_termune_lx_signature"
const userAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/124.0.0.0 Safari/537.36"

var qualities = []string{"128k", "320k", "flac", "flac24bit"}

type sourceScript struct {
	Name        string `json:"name"`
	Author      string `json:"author"`
	Version     string `json:"version"`
	Origin      string `json:"origin"`
	Description string `json:"description"`
	Homepage    string `json:"homepage"`
	Code        string `json:"code"`
}

type sourceFile struct {
	Scripts []sourceScript `json:"scripts"`
	Active  *int           `json:"active"`
}

type sourceRow struct {
	Index  int
	Name   string
	Active bool
}

type platformCapabilities struct {
	Actions   []string `json:"actions"`
	Qualities []string `json:"qualitys"`
}

type track struct {
	Platform string `json:"platform"`
	Title    string `json:"title"`
	Artist   string `json:"artist"`
	Album    string `json:"album"`
	Info     string `json:"info"`
}

type playback struct {
	Track   *track
	URL     string
	Created time.Time
}

type engine struct {
	mu              sync.Mutex
	config          sourceFile
	sourceRevision  string
	data            string
	key             []byte
	token           string
	client          *http.Client
	script          *http.Client
	audio           *http.Client
	audioTickets    map[string]playback
	recommendations map[string]recommendation
	work            chan struct{}
}

func newEngine(data, token string) (*engine, error) {
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.Proxy = nil
	transport.DialContext = publicDial
	transport.ResponseHeaderTimeout = 14 * time.Second
	transport.MaxIdleConnsPerHost = 4
	redirects := func(request *http.Request, previous []*http.Request) error {
		if len(previous) > 4 || request.URL.User != nil {
			return errors.New("Invalid upstream redirect")
		}
		return nil
	}
	s := &engine{
		sourceRevision: newTicket(),
		data:           data, token: token, client: &http.Client{Transport: transport, Timeout: 15 * time.Second, CheckRedirect: redirects},
		script: &http.Client{Transport: transport, CheckRedirect: redirects}, audio: &http.Client{Transport: transport, CheckRedirect: redirects},
		audioTickets: make(map[string]playback), recommendations: make(map[string]recommendation), work: make(chan struct{}, 4),
	}
	content, err := os.ReadFile(filepath.Join(data, "sources.json"))
	if err == nil {
		if err := json.Unmarshal(content, &s.config); err != nil {
			return nil, err
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	keyPath := filepath.Join(data, "track-key")
	s.key, err = os.ReadFile(keyPath)
	if errors.Is(err, os.ErrNotExist) {
		s.key = []byte(newTicket() + newTicket())
		err = os.WriteFile(keyPath, s.key, 0600)
	}
	if err == nil && len(s.key) != 64 {
		err = errors.New("云端歌曲签名密钥格式无效")
	}
	return s, err
}

func newTicket() string {
	var data [16]byte
	_, _ = rand.Read(data[:])
	return hex.EncodeToString(data[:])
}

func (s *engine) rows() ([]sourceRow, string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	rows := make([]sourceRow, 0, len(s.config.Scripts))
	for i, item := range s.config.Scripts {
		rows = append(rows, sourceRow{i, item.Name, s.config.Active != nil && *s.config.Active == i})
	}
	return rows, s.sourceRevision
}

func (s *engine) active() (sourceScript, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.config.Active == nil || *s.config.Active < 0 || *s.config.Active >= len(s.config.Scripts) {
		return sourceScript{}, false
	}
	return s.config.Scripts[*s.config.Active], true
}

// Save the same disk schema as the earlier engine so existing volumes work in place.
func (s *engine) saveSources(next sourceFile) error {
	file, err := os.CreateTemp(s.data, ".sources-")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	err = json.NewEncoder(file).Encode(next)
	if err = errors.Join(err, file.Close()); err != nil {
		return err
	}
	if err := os.Rename(file.Name(), filepath.Join(s.data, "sources.json")); err != nil {
		return err
	}
	s.config = next
	s.sourceRevision = newTicket()
	return nil
}

func validURL(raw string) (*url.URL, error) {
	address, err := url.Parse(raw)
	if err != nil || address.Hostname() == "" || address.User != nil || (address.Scheme != "https" && address.Scheme != "http") {
		return nil, errors.New("Invalid HTTP(S) URL")
	}
	return address, nil
}

var metadataLine = regexp.MustCompile(`^\s*\*?\s*@(\w+)\s+(.+?)\s*$`)

func parseSource(origin, code string) (sourceScript, error) {
	if len(code) > scriptLimit || !utf8.ValidString(code) {
		return sourceScript{}, errors.New("Source scripts must be UTF-8 and no larger than 1 MiB")
	}
	clean := strings.TrimSpace(strings.TrimPrefix(code, "\ufeff"))
	if !strings.HasPrefix(clean, "/*") {
		return sourceScript{}, errors.New("The script header is missing @name")
	}
	header, _, _ := strings.Cut(strings.TrimPrefix(clean, "/*"), "*/")
	meta := map[string]string{}
	for _, line := range strings.Split(header, "\n") {
		if values := metadataLine.FindStringSubmatch(line); len(values) > 0 {
			value := []rune(values[2])
			meta[values[1]] = string(value[:min(len(value), 256)])
		}
	}
	if meta["name"] == "" {
		return sourceScript{}, errors.New("The script header is missing @name")
	}
	return sourceScript{meta["name"], meta["author"], meta["version"], origin, meta["description"], meta["homepage"], code}, nil
}

var errDuplicateSource = errors.New("Source already exists")

func sourceOriginKey(origin string) string {
	address, err := validURL(origin)
	if err != nil || address.Scheme != "https" {
		return ""
	}
	address.Fragment = ""
	address.Host = strings.ToLower(address.Host)
	if address.Port() == "443" {
		host := address.Hostname()
		if strings.Contains(host, ":") {
			address.Host = "[" + host + "]"
		} else {
			address.Host = host
		}
	}
	if address.Path == "" {
		address.Path = "/"
	}
	return address.String()
}

type sourceIdentities struct {
	origins map[string]struct{}
	scripts map[[32]byte]struct{}
}

func newSourceIdentities(sources []sourceScript) sourceIdentities {
	ids := sourceIdentities{make(map[string]struct{}), make(map[[32]byte]struct{})}
	for _, source := range sources {
		ids.add(source)
	}
	return ids
}

func sourceCodeKey(code string) [32]byte {
	code = strings.TrimSpace(strings.TrimPrefix(code, "\ufeff"))
	return sha256.Sum256([]byte(strings.ReplaceAll(code, "\r\n", "\n")))
}

func (ids sourceIdentities) add(source sourceScript) {
	if key := sourceOriginKey(source.Origin); key != "" {
		ids.origins[key] = struct{}{}
	}
	ids.scripts[sourceCodeKey(source.Code)] = struct{}{}
}

func (ids sourceIdentities) contains(source sourceScript) bool {
	_, sameOrigin := ids.origins[sourceOriginKey(source.Origin)]
	_, sameCode := ids.scripts[sourceCodeKey(source.Code)]
	return sameOrigin || sameCode
}

func (s *engine) importSources(ctx context.Context, origins []string, script string) (int, []string) {
	var added []sourceScript
	var failures []string
	s.mu.Lock()
	known := newSourceIdentities(s.config.Scripts)
	s.mu.Unlock()
	type imported struct {
		source sourceScript
		err    error
	}
	claim := func(source sourceScript) error {
		if known.contains(source) {
			return errDuplicateSource
		}
		known.add(source)
		return nil
	}
	record := func(origin string, result imported) {
		if result.err != nil {
			failures = append(failures, fmt.Sprintf("%s：%v", origin, result.err))
		} else {
			added = append(added, result.source)
		}
	}
	ctx, cancel := context.WithTimeout(ctx, 60*time.Second)
	defer cancel()
	if script != "" {
		source, err := parseSource("upload.js", script)
		if err == nil {
			err = claim(source)
		}
		if err == nil {
			_, err = s.runScript(ctx, source, nil, "")
		}
		record("upload.js", imported{source, err})
	}
	if len(origins) > sourceLimit {
		failures = append(failures, "Import up to 32 links at a time")
		origins = origins[:sourceLimit]
	}
	for start := 0; start < len(origins); start += 4 {
		batch := origins[start:min(start+4, len(origins))]
		results := make([]imported, len(batch))
		var workers sync.WaitGroup
		for i, origin := range batch {
			workers.Go(func() {
				if ctx.Err() != nil {
					results[i].err = errors.New("Batch import timed out")
					return
				}
				address, err := validURL(origin)
				if err != nil || address.Scheme != "https" {
					results[i].err = errors.New("An HTTPS source link is required")
					return
				}
				if _, exists := known.origins[sourceOriginKey(origin)]; exists {
					results[i].err = errDuplicateSource
					return
				}
				code, err := s.get(ctx, address.String(), nil, nil, scriptLimit)
				if err != nil {
					results[i].err = err
					return
				}
				source, err := parseSource(origin, string(code))
				results[i] = imported{source, err}
			})
		}
		workers.Wait()
		for i := range results {
			result := &results[i]
			if result.err != nil {
				continue
			}
			result.err = claim(result.source)
			if result.err == nil {
				workers.Go(func() {
					_, result.err = s.runScript(ctx, result.source, nil, "")
				})
			}
		}
		workers.Wait()
		for i, result := range results {
			record(batch[i], result)
		}
	}
	if len(added) == 0 && len(failures) == 0 {
		return 0, []string{"Enter an HTTPS link or provide a JavaScript source"}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	next := s.config
	next.Scripts = append([]sourceScript(nil), next.Scripts...)
	known = newSourceIdentities(next.Scripts)
	initialCount := len(next.Scripts)
	overLimit := false
	for _, source := range added {
		if known.contains(source) {
			failures = append(failures, fmt.Sprintf("%s：%v", source.Origin, errDuplicateSource))
			continue
		}
		if len(next.Scripts) >= sourceLimit {
			overLimit = true
			continue
		}
		next.Scripts = append(next.Scripts, source)
		known.add(source)
	}
	if overLimit {
		failures = append(failures, "The 32-source limit has been reached")
	}
	count := len(next.Scripts) - initialCount
	if count == 0 {
		return 0, failures
	}
	if next.Active == nil {
		next.Active = &initialCount
	}
	if err := s.saveSources(next); err != nil {
		return 0, append(failures, "Could not save sources: "+err.Error())
	}
	return count, failures
}

var errStaleSources = errors.New("The source list changed. Select a source and try again.")

func (s *engine) editSource(ctx context.Context, action string, index int, revision string) error {
	s.mu.Lock()
	if revision != s.sourceRevision {
		s.mu.Unlock()
		return errStaleSources
	}
	if index < 0 || index >= len(s.config.Scripts) {
		s.mu.Unlock()
		return errors.New("Source not found")
	}
	if action == "enable" {
		candidate := s.config.Scripts[index]
		s.mu.Unlock()
		if _, err := s.runScript(ctx, candidate, nil, ""); err != nil {
			return err
		}
		s.mu.Lock()
		defer s.mu.Unlock()
		if revision != s.sourceRevision {
			return errStaleSources
		}
		next := s.config
		next.Active = &index
		return s.saveSources(next)
	}
	defer s.mu.Unlock()
	next := s.config
	next.Scripts = append([]sourceScript(nil), next.Scripts...)
	next.Scripts = append(next.Scripts[:index], next.Scripts[index+1:]...)
	if next.Active != nil {
		active := *next.Active
		if active == index {
			next.Active = nil
		} else if active > index {
			active--
			next.Active = &active
		}
	}
	return s.saveSources(next)
}

type scriptResult struct {
	capabilities map[string]platformCapabilities
	response     *http.Response
	address      string
}

func (s *engine) runScript(parent context.Context, source sourceScript, info map[string]any, platform string) (scriptResult, error) {
	select {
	case s.work <- struct{}{}:
		defer func() { <-s.work }()
	case <-parent.Done():
		return scriptResult{}, parent.Err()
	}
	ctx, cancel := context.WithTimeout(parent, 15*time.Second)
	defer cancel()
	vm := goja.New()
	vm.SetMaxCallStackSize(512)
	stop := context.AfterFunc(ctx, func() { vm.Interrupt("Source script timed out") })
	defer stop()
	meta, _ := json.Marshal(map[string]string{"name": source.Name, "author": source.Author, "version": source.Version, "description": source.Description, "homepage": source.Homepage, "rawScript": source.Code})
	_ = vm.Set("__lxMetadata", string(meta))
	_ = vm.Set("__lxMd5", func(value string) string { sum := md5.Sum([]byte(value)); return hex.EncodeToString(sum[:]) })
	_ = vm.Set("__lxRequest", func(raw, options string) string {
		result, err := s.scriptRequest(ctx, raw, options)
		if err != nil {
			result = map[string]any{"error": err.Error()}
		}
		data, _ := json.Marshal(result)
		return string(data)
	})
	bridgeProgram, err := compiledBridge()
	if err != nil {
		return scriptResult{}, err
	}
	if _, err = vm.RunProgram(bridgeProgram); err != nil {
		return scriptResult{}, fmt.Errorf("Could not initialize the LX API: %w", shortScriptError(err))
	}
	program, err := goja.Compile("source.js", strings.TrimPrefix(source.Code, "\ufeff"), false)
	if err != nil {
		return scriptResult{}, fmt.Errorf("Source script syntax error: %w", shortScriptError(err))
	}
	if _, err = vm.RunProgram(program); err != nil {
		return scriptResult{}, fmt.Errorf("Source script failed: %w", shortScriptError(err))
	}
	capability, ok := goja.AssertFunction(vm.Get("__lxCapabilities"))
	if !ok {
		return scriptResult{}, errors.New("Source initialization interface is unavailable")
	}
	value, err := capability(goja.Undefined())
	var result scriptResult
	if err != nil {
		return result, fmt.Errorf("Could not initialize the source: %w", shortScriptError(err))
	}
	if err = json.Unmarshal([]byte(value.String()), &result.capabilities); err != nil || result.capabilities == nil {
		return result, errors.New("Invalid source capabilities")
	}
	if info == nil {
		return result, nil
	}
	caps := result.capabilities[platform]
	handle, ok := goja.AssertFunction(vm.Get("__lxHandle"))
	if !ok {
		return result, errors.New("音源缺少请求处理器")
	}
	for i := len(qualities) - 1; i >= 0; i-- {
		quality := qualities[i]
		if !contains(caps.Actions, "musicUrl") || !contains(caps.Qualities, quality) {
			continue
		}
		payload, _ := json.Marshal(map[string]any{"source": platform, "action": "musicUrl", "info": map[string]any{"type": quality, "musicInfo": info}})
		v, err := handle(goja.Undefined(), vm.ToValue(string(payload)))
		if err != nil {
			continue
		}
		promise, ok := v.Export().(*goja.Promise)
		if !ok || promise.State() != goja.PromiseStateFulfilled {
			continue
		}
		address, err := validURL(promise.Result().String())
		if err != nil {
			continue
		}
		response, err := s.requestAudio(parent, address.String(), "bytes=0-")
		if err == nil {
			result.response = response
			result.address = address.String()
			return result, nil
		}
	}
	return result, errors.New("音源未能提供可用的播放链接")
}

var compiledBridge = sync.OnceValues(func() (*goja.Program, error) {
	return goja.Compile("lx-bridge.js", bridgeScript, false)
})

func shortScriptError(err error) error {
	line, _, _ := strings.Cut(err.Error(), "\n")
	chars := []rune(line)
	return errors.New(string(chars[:min(240, len(chars))]))
}

func contains(list []string, want string) bool {
	for _, item := range list {
		if item == want {
			return true
		}
	}
	return false
}

func (s *engine) scriptRequest(ctx context.Context, raw, encoded string) (map[string]any, error) {
	address, err := validURL(raw)
	if err != nil {
		return nil, err
	}
	var options struct {
		Method  string
		Timeout int
		Headers map[string]any
		Body    any
		Form    map[string]any
	}
	if err = json.Unmarshal([]byte(encoded), &options); err != nil {
		return nil, errors.New("无效的请求参数")
	}
	if options.Method == "" {
		options.Method = http.MethodGet
	}
	if options.Timeout <= 0 {
		options.Timeout = 6000
	}
	ctx, cancel := context.WithTimeout(ctx, time.Duration(min(options.Timeout, 6000))*time.Millisecond)
	defer cancel()
	var body io.Reader
	kind := ""
	switch value := options.Body.(type) {
	case string:
		body = strings.NewReader(value)
	case map[string]any:
		data, _ := json.Marshal(value)
		body = bytes.NewReader(data)
		kind = "application/json"
	default:
		if options.Form != nil {
			form := url.Values{}
			for key, v := range options.Form {
				form.Set(key, fmt.Sprint(v))
			}
			body = strings.NewReader(form.Encode())
			kind = "application/x-www-form-urlencoded"
		}
	}
	request, err := http.NewRequestWithContext(ctx, strings.ToUpper(options.Method), address.String(), body)
	if err != nil {
		return nil, err
	}
	if kind != "" {
		request.Header.Set("Content-Type", kind)
	}
	request.Header.Set("User-Agent", userAgent)
	for key, value := range options.Headers {
		if header, ok := value.(string); ok {
			request.Header.Set(key, header)
		}
	}
	response, err := s.script.Do(request)
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	rawBody, err := readLimited(response.Body, 2*scriptLimit)
	if err != nil {
		return nil, err
	}
	var content any
	if json.Unmarshal(rawBody, &content) != nil {
		content = string(rawBody)
	}
	headers := map[string]string{}
	for key, value := range response.Header {
		headers[strings.ToLower(key)] = strings.Join(value, ", ")
	}
	return map[string]any{"statusCode": response.StatusCode, "headers": headers, "body": content}, nil
}

func readLimited(body io.Reader, limit int64) ([]byte, error) {
	data, err := io.ReadAll(io.LimitReader(body, limit+1))
	if int64(len(data)) > limit {
		return nil, errors.New("Upstream response exceeded the size limit")
	}
	return data, err
}

func (s *engine) get(ctx context.Context, raw string, query url.Values, headers http.Header, limit int64) ([]byte, error) {
	address, err := validURL(raw)
	if err != nil {
		return nil, err
	}
	if query != nil {
		address.RawQuery = query.Encode()
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, address.String(), nil)
	if err != nil {
		return nil, err
	}
	request.Header.Set("User-Agent", userAgent)
	for key, values := range headers {
		request.Header[key] = values
	}
	return s.readUpstream(request, limit)
}

func (s *engine) readUpstream(request *http.Request, limit int64) ([]byte, error) {
	response, err := s.client.Do(request)
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	if response.StatusCode < 200 || response.StatusCode > 299 {
		return nil, fmt.Errorf("Upstream HTTP %d", response.StatusCode)
	}
	return readLimited(response.Body, limit)
}

func parseInfo(raw string) (map[string]any, error) {
	var info map[string]any
	decoder := json.NewDecoder(strings.NewReader(raw))
	decoder.UseNumber()
	if err := decoder.Decode(&info); err != nil || info == nil {
		return nil, errors.New("无效的歌曲信息")
	}
	return info, nil
}

func (s *engine) signature(platform string, info map[string]any) []byte {
	var data bytes.Buffer
	enc := json.NewEncoder(&data)
	enc.SetEscapeHTML(false)
	_ = enc.Encode([]any{platform, info})
	mac := hmac.New(sha256.New, s.key)
	_, _ = mac.Write(bytes.TrimSuffix(data.Bytes(), []byte{'\n'}))
	return mac.Sum(nil)
}

func (s *engine) sign(tracks []track) []track {
	for i := range tracks {
		info, err := parseInfo(tracks[i].Info)
		if err != nil {
			continue
		}
		info[signatureKey] = base64.RawURLEncoding.EncodeToString(s.signature(tracks[i].Platform, info))
		data, _ := json.Marshal(info)
		tracks[i].Info = string(data)
	}
	if tracks == nil {
		return []track{}
	}
	return tracks
}

func (s *engine) verified(t track) (map[string]any, error) {
	info, err := parseInfo(t.Info)
	if err != nil {
		return nil, err
	}
	signature, err := base64.RawURLEncoding.DecodeString(text(info[signatureKey]))
	delete(info, signatureKey)
	if err != nil || !hmac.Equal(signature, s.signature(t.Platform, info)) {
		return nil, errors.New("请从云端搜索或发现页选择这首歌")
	}
	return info, nil
}

type cloudCall struct {
	Operation  string
	Query      string
	Platforms  []string
	Key        string
	ID         uint64
	Channel    uint16
	PlaylistID string `json:"playlist_id"`
	Cursor     string
	Tracks     []track
	Ticket     string
	Track      track
}

func (s *engine) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if s.token != "" && subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), []byte("Bearer "+s.token)) != 1 {
		cloudJSON(w, 401, map[string]string{"error": "云端音源访问令牌无效"})
		return
	}
	if r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/api/lx/audio/") {
		s.stream(w, r)
		return
	}
	if r.Method != http.MethodPost || r.URL.Path != "/api/lx" {
		http.NotFound(w, r)
		return
	}
	var call cloudCall
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&call); err != nil {
		cloudJSON(w, 400, map[string]string{"error": "云端音源请求格式无效"})
		return
	}
	value, err := s.call(r.Context(), call)
	if err != nil {
		cloudJSON(w, 400, map[string]string{"error": err.Error()})
		return
	}
	cloudJSON(w, 200, value)
}

func cloudJSON(w http.ResponseWriter, status int, data any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(data)
}

func (s *engine) requestAudio(ctx context.Context, address, byteRange string) (*http.Response, error) {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, address, nil)
	if err != nil {
		return nil, err
	}
	request.Header.Set("Range", byteRange)
	request.Header.Set("User-Agent", userAgent)
	response, err := s.audio.Do(request)
	if err != nil {
		return nil, err
	}
	content := strings.ToLower(strings.TrimSpace(strings.SplitN(response.Header.Get("Content-Type"), ";", 2)[0]))
	if (response.StatusCode != 200 && response.StatusCode != 206) || strings.HasPrefix(content, "text/") || content == "application/json" || strings.HasSuffix(content, "+json") {
		response.Body.Close()
		return nil, errors.New("上游未返回可用音频")
	}
	return response, nil
}

func (s *engine) stream(w http.ResponseWriter, r *http.Request) {
	token := strings.TrimPrefix(r.URL.Path, "/api/lx/audio/")
	s.mu.Lock()
	entry, ok := s.audioTickets[token]
	s.mu.Unlock()
	if !ok || time.Since(entry.Created) > 30*time.Minute {
		cloudJSON(w, 404, map[string]string{"error": "播放凭证已过期"})
		return
	}
	byteRange := r.Header.Get("Range")
	if byteRange == "" {
		byteRange = "bytes=0-"
	}
	start, valid := strings.CutPrefix(byteRange, "bytes=")
	start, end := strings.CutSuffix(start, "-")
	if _, err := strconv.ParseUint(start, 10, 64); !valid || !end || err != nil {
		cloudJSON(w, 416, map[string]string{"error": "音频范围无效"})
		return
	}
	var response *http.Response
	var err error
	if entry.Track != nil {
		source, active := s.active()
		if !active {
			cloudJSON(w, 502, map[string]string{"error": "服务器还没有启用音源"})
			return
		}
		var info map[string]any
		info, err = s.verified(*entry.Track)
		if err == nil {
			var result scriptResult
			result, err = s.runScript(r.Context(), source, info, entry.Track.Platform)
			if err == nil {
				response = result.response
				entry.Track = nil
				entry.URL = result.address
				s.mu.Lock()
				if _, exists := s.audioTickets[token]; exists {
					s.audioTickets[token] = entry
				}
				s.mu.Unlock()
				if byteRange != "bytes=0-" {
					response.Body.Close()
					response, err = s.requestAudio(r.Context(), entry.URL, byteRange)
				}
			}
		}
	} else {
		response, err = s.requestAudio(r.Context(), entry.URL, byteRange)
	}
	if err != nil {
		cloudJSON(w, 502, map[string]string{"error": err.Error()})
		return
	}
	defer response.Body.Close()
	for _, name := range []string{"Content-Type", "Content-Range", "Content-Length", "Accept-Ranges"} {
		if value := response.Header.Get(name); value != "" {
			w.Header().Set(name, value)
		}
	}
	w.WriteHeader(response.StatusCode)
	_, _ = io.Copy(w, response.Body)
}
