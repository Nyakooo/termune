package main

// Public search and play API: a plain REST surface plus an MCP endpoint.
// Both resolve audio through the same active source as the Termune client, and
// neither stores audio: the caller receives a URL and does the playback itself.

import (
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strconv"
	"strings"
	"time"
)

const (
	apiTicketTTL = 30 * time.Minute
	apiMaxTracks = 30
	mcpVersion   = "2025-06-18"
)

type api struct {
	cloud *engine
	token string
}

func newAPI(cloud *engine, token string) *api {
	return &api{cloud: cloud, token: token}
}

func (a *api) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.URL.Path == "/mcp" {
		// Some MCP clients cannot set headers, so a query token is accepted too.
		if !a.authorized(r, true) {
			apiJSON(w, http.StatusUnauthorized, map[string]any{"error": "访问令牌无效"})
			return
		}
		a.mcp(w, r)
		return
	}
	// The ticket is the credential here, so plain players can fetch audio
	// without sending an Authorization header.
	if strings.HasPrefix(r.URL.Path, "/api/v1/stream/") {
		a.stream(w, r)
		return
	}
	switch r.URL.Path {
	case "/api/v1/search":
		if !a.authorized(r, false) {
			apiJSON(w, http.StatusUnauthorized, map[string]any{"error": "访问令牌无效"})
			return
		}
		a.searchRoute(w, r)
	case "/api/v1/play":
		if !a.authorized(r, false) {
			apiJSON(w, http.StatusUnauthorized, map[string]any{"error": "访问令牌无效"})
			return
		}
		a.playRoute(w, r)
	default:
		http.NotFound(w, r)
	}
}

func (a *api) authorized(r *http.Request, allowQuery bool) bool {
	if a.token == "" {
		return true
	}
	if subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), []byte("Bearer "+a.token)) == 1 {
		return true
	}
	return allowQuery && subtle.ConstantTimeCompare([]byte(r.URL.Query().Get("token")), []byte(a.token)) == 1
}

func apiJSON(w http.ResponseWriter, status int, data any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(data)
}

func platformKeys(raw string) ([]string, error) {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "", "all", "全部":
		return platforms([]string{"kw", "wy"}), nil
	case "wy", "netease", "163", "网易云":
		return []string{"wy"}, nil
	case "kw", "kuwo", "酷我":
		return []string{"kw"}, nil
	default:
		return nil, errors.New("platform 仅支持 wy（网易云）或 kw（酷我），留空表示全部")
	}
}

type song struct {
	Platform  string   `json:"platform"`
	ID        string   `json:"id"`
	Title     string   `json:"title"`
	Artist    string   `json:"artist"`
	Album     string   `json:"album"`
	Duration  int      `json:"duration_seconds"`
	Cover     string   `json:"cover,omitempty"`
	Qualities []string `json:"qualities,omitempty"`
	Track     track    `json:"track"`
}

type searchResult struct {
	Query     string   `json:"query"`
	Platforms []string `json:"platforms"`
	Count     int      `json:"count"`
	Tracks    []song   `json:"tracks"`
	Failures  []string `json:"failures,omitempty"`
}

func (a *api) search(ctx context.Context, term, platform string, limit int) (searchResult, error) {
	term = strings.TrimSpace(term)
	if term == "" {
		return searchResult{}, errors.New("query 不能为空")
	}
	if len(term) > 1024 {
		return searchResult{}, errors.New("query 不能超过 1024 字节")
	}
	keys, err := platformKeys(platform)
	if err != nil {
		return searchResult{}, err
	}
	if limit <= 0 {
		limit = 10
	}
	limit = min(limit, apiMaxTracks)
	tracks, failures := a.cloud.search(ctx, keys, term, 0)
	tracks = a.cloud.sign(tracks)
	if len(tracks) > limit {
		tracks = tracks[:limit]
	}
	result := searchResult{Query: term, Platforms: keys, Count: len(tracks), Tracks: make([]song, 0, len(tracks))}
	for _, item := range tracks {
		result.Tracks = append(result.Tracks, describe(item))
	}
	for _, failure := range failures {
		result.Failures = append(result.Failures, failure[0]+"："+failure[1])
	}
	return result, nil
}

func describe(item track) song {
	info, _ := parseInfo(item.Info)
	id := ""
	if raw, ok := info["songmid"]; ok && raw != nil {
		id = fmt.Sprint(raw)
	}
	duration := 0
	if parts := strings.Split(text(info["interval"]), ":"); len(parts) == 2 {
		minutes, _ := strconv.Atoi(parts[0])
		seconds, _ := strconv.Atoi(parts[1])
		duration = minutes*60 + seconds
	}
	var qualities []string
	for _, value := range array(info["types"]) {
		if name := text(object(value)["type"]); name != "" {
			qualities = append(qualities, name)
		}
	}
	return song{
		Platform: item.Platform, ID: id, Title: item.Title, Artist: item.Artist,
		Album: item.Album, Duration: duration, Cover: text(info["img"]),
		Qualities: qualities, Track: item,
	}
}

func (a *api) searchRoute(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 GET"})
		return
	}
	values := r.URL.Query()
	term := values.Get("q")
	if strings.TrimSpace(term) == "" {
		term = values.Get("query")
	}
	limit := 0
	if raw := values.Get("limit"); raw != "" {
		parsed, err := strconv.Atoi(raw)
		if err != nil {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "limit 必须是整数"})
			return
		}
		limit = parsed
	}
	result, err := a.search(r.Context(), term, values.Get("platform"), limit)
	if err != nil {
		apiJSON(w, http.StatusBadRequest, map[string]any{"error": err.Error()})
		return
	}
	apiJSON(w, http.StatusOK, result)
}

type playRequest struct {
	Platform string `json:"platform"`
	ID       string `json:"id"`
	Track    *track `json:"track"`
}

type playResult struct {
	Platform  string `json:"platform"`
	Title     string `json:"title"`
	Artist    string `json:"artist"`
	URL       string `json:"url"`
	StreamURL string `json:"stream_url"`
	ExpiresIn int    `json:"expires_in"`
}

func (a *api) playRoute(w http.ResponseWriter, r *http.Request) {
	var request playRequest
	switch r.Method {
	case http.MethodGet:
		request.Platform = r.URL.Query().Get("platform")
		request.ID = r.URL.Query().Get("id")
	case http.MethodPost:
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&request); err != nil {
			apiJSON(w, http.StatusBadRequest, map[string]any{"error": "请求体不是有效 JSON"})
			return
		}
	default:
		apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 GET 或 POST"})
		return
	}
	result, status, err := a.play(r, request)
	if err != nil {
		apiJSON(w, status, map[string]any{"error": err.Error()})
		return
	}
	apiJSON(w, http.StatusOK, result)
}

func (a *api) play(r *http.Request, request playRequest) (playResult, int, error) {
	server := a.cloud
	var platform, title, artist string
	var info map[string]any
	if request.Track != nil {
		verified, err := server.verified(*request.Track)
		if err != nil {
			return playResult{}, http.StatusBadRequest, err
		}
		info = verified
		platform, title, artist = request.Track.Platform, request.Track.Title, request.Track.Artist
	} else {
		platform = strings.ToLower(strings.TrimSpace(request.Platform))
		id := strings.TrimSpace(request.ID)
		if platform != "wy" && platform != "kw" {
			return playResult{}, http.StatusBadRequest, errors.New("platform 仅支持 wy 或 kw")
		}
		if id == "" {
			return playResult{}, http.StatusBadRequest, errors.New("缺少 id；也可以直接传 search_songs 返回的 track")
		}
		info = songInfo(platform, id)
	}
	source, ok := server.active()
	if !ok {
		return playResult{}, http.StatusConflict, errors.New("服务器还没有启用音源，请先在管理页导入并启用")
	}
	resolved, err := server.runScript(r.Context(), source, info, platform)
	if resolved.response != nil {
		resolved.response.Body.Close()
	}
	if err != nil {
		return playResult{}, http.StatusBadGateway, err
	}
	ticket := issueTicket(server, resolved.address)
	return playResult{
		Platform: platform, Title: title, Artist: artist, URL: resolved.address,
		StreamURL: baseURL(r) + "/api/v1/stream/" + ticket,
		ExpiresIn: int(apiTicketTTL.Seconds()),
	}, http.StatusOK, nil
}

// songInfo mirrors the metadata shape produced by search, so scripts that read
// musicInfo.songmid keep working. Kuwo uses string ids, NetEase numeric ones.
func songInfo(platform, id string) map[string]any {
	var mid any = id
	if platform == "wy" {
		if parsed, err := strconv.ParseUint(id, 10, 64); err == nil {
			mid = json.Number(strconv.FormatUint(parsed, 10))
		}
	}
	return map[string]any{"songmid": mid, "source": platform}
}

func issueTicket(server *engine, address string) string {
	key := newTicket()
	server.mu.Lock()
	defer server.mu.Unlock()
	for id, item := range server.audioTickets {
		if time.Since(item.Created) > apiTicketTTL {
			delete(server.audioTickets, id)
		}
	}
	if len(server.audioTickets) >= 64 {
		for id := range server.audioTickets {
			delete(server.audioTickets, id)
			break
		}
	}
	server.audioTickets[key] = playback{URL: address, Created: time.Now()}
	return key
}

func (a *api) stream(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		apiJSON(w, http.StatusMethodNotAllowed, map[string]any{"error": "仅支持 GET"})
		return
	}
	ticket := strings.TrimPrefix(r.URL.Path, "/api/v1/stream/")
	server := a.cloud
	server.mu.Lock()
	entry, ok := server.audioTickets[ticket]
	server.mu.Unlock()
	if !ok || entry.URL == "" || time.Since(entry.Created) > apiTicketTTL {
		apiJSON(w, http.StatusNotFound, map[string]any{"error": "播放凭证已过期，请重新调用 /api/v1/play"})
		return
	}
	byteRange := r.Header.Get("Range")
	if byteRange == "" {
		byteRange = "bytes=0-"
	}
	response, err := server.requestAudio(r.Context(), entry.URL, byteRange)
	if err != nil {
		apiJSON(w, http.StatusBadGateway, map[string]any{"error": err.Error()})
		return
	}
	defer response.Body.Close()
	for _, name := range []string{"Content-Type", "Content-Range", "Content-Length", "Accept-Ranges"} {
		if value := response.Header.Get(name); value != "" {
			w.Header().Set(name, value)
		}
	}
	w.WriteHeader(response.StatusCode)
	if r.Method == http.MethodHead {
		return
	}
	_, _ = io.Copy(w, response.Body)
}

func baseURL(r *http.Request) string {
	scheme := "http"
	if r.TLS != nil {
		scheme = "https"
	}
	if forwarded := r.Header.Get("X-Forwarded-Proto"); forwarded == "https" || forwarded == "http" {
		scheme = forwarded
	}
	host := r.Host
	if host == "" {
		host = "127.0.0.1:18195"
	}
	return scheme + "://" + host
}

type rpcRequest struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id,omitempty"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params,omitempty"`
}

type rpcError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}

type rpcResponse struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id,omitempty"`
	Result  any             `json:"result,omitempty"`
	Error   *rpcError       `json:"error,omitempty"`
}

func (a *api) mcp(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		w.Header().Set("Allow", "POST")
		http.Error(w, "MCP 端点仅接受 POST", http.StatusMethodNotAllowed)
		return
	}
	var request rpcRequest
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&request); err != nil {
		apiJSON(w, http.StatusBadRequest, rpcResponse{JSONRPC: "2.0", Error: &rpcError{Code: -32700, Message: "请求解析失败"}})
		return
	}
	// A request without an id is a notification: acknowledge and send no body.
	if len(request.ID) == 0 || string(request.ID) == "null" {
		w.WriteHeader(http.StatusAccepted)
		return
	}
	response := rpcResponse{JSONRPC: "2.0", ID: request.ID}
	result, fault := a.mcpCall(r, request)
	if fault != nil {
		response.Error = &rpcError{Code: fault.code, Message: fault.message}
	} else {
		response.Result = result
	}
	apiJSON(w, http.StatusOK, response)
}

type rpcFault struct {
	code    int
	message string
}

func (f *rpcFault) Error() string { return f.message }

func (a *api) mcpCall(r *http.Request, request rpcRequest) (any, *rpcFault) {
	switch request.Method {
	case "initialize":
		return a.mcpInitialize(request.Params), nil
	case "ping":
		return map[string]any{}, nil
	case "tools/list":
		return map[string]any{"tools": mcpTools}, nil
	case "tools/call":
		return a.mcpToolCall(r, request.Params)
	default:
		return nil, &rpcFault{-32601, "未知的 MCP 方法：" + request.Method}
	}
}

func (a *api) mcpInitialize(params json.RawMessage) any {
	var request struct {
		ProtocolVersion string `json:"protocolVersion"`
	}
	_ = json.Unmarshal(params, &request)
	version := mcpVersion
	for _, supported := range []string{"2024-11-05", "2025-03-26", "2025-06-18"} {
		if request.ProtocolVersion == supported {
			version = supported
			break
		}
	}
	return map[string]any{
		"protocolVersion": version,
		"capabilities":    map[string]any{"tools": map[string]any{"listChanged": false}},
		"serverInfo":      map[string]any{"name": "termune-lx-proxy", "version": "1.0.0"},
	}
}

var mcpTools = []map[string]any{
	{
		"name": "search_songs",
		"description": "按歌名或关键词搜索歌曲，返回平台、歌曲 ID、歌名、歌手、专辑、时长、封面与可用音质。" +
			"返回的 track 对象可以直接传给 play_song。",
		"inputSchema": map[string]any{
			"type": "object",
			"properties": map[string]any{
				"query":    map[string]any{"type": "string", "description": "歌名或关键词，例如「七里香」"},
				"platform": map[string]any{"type": "string", "enum": []string{"all", "wy", "kw"}, "description": "wy 网易云，kw 酷我，默认 all"},
				"limit":    map[string]any{"type": "integer", "minimum": 1, "maximum": apiMaxTracks, "description": "返回条数，默认 10"},
			},
			"required": []string{"query"},
		},
	},
	{
		"name": "play_song",
		"description": "获取歌曲的直接播放地址。音频由调用方播放，服务端不保存音频文件。" +
			"stream_url 走本服务转发，可直接用于播放器；url 是上游原始地址，可能带时效或来源限制。",
		"inputSchema": map[string]any{
			"type": "object",
			"properties": map[string]any{
				"platform": map[string]any{"type": "string", "enum": []string{"wy", "kw"}, "description": "歌曲平台"},
				"id":       map[string]any{"type": "string", "description": "search_songs 返回的歌曲 ID"},
				"track":    map[string]any{"type": "object", "description": "search_songs 返回的 track 对象，填写后无需 platform 和 id"},
			},
		},
	},
}

func (a *api) mcpToolCall(r *http.Request, params json.RawMessage) (any, *rpcFault) {
	var call struct {
		Name      string          `json:"name"`
		Arguments json.RawMessage `json:"arguments"`
	}
	if err := json.Unmarshal(params, &call); err != nil {
		return nil, &rpcFault{-32602, "tools/call 参数无效"}
	}
	switch call.Name {
	case "search_songs":
		var args struct {
			Query    string `json:"query"`
			Platform string `json:"platform"`
			Limit    int    `json:"limit"`
		}
		if err := json.Unmarshal(call.Arguments, &args); err != nil {
			return toolError("search_songs 参数无效：" + err.Error()), nil
		}
		result, err := a.search(r.Context(), args.Query, args.Platform, args.Limit)
		if err != nil {
			return toolError(err.Error()), nil
		}
		return toolResult(result), nil
	case "play_song":
		var args playRequest
		if err := json.Unmarshal(call.Arguments, &args); err != nil {
			return toolError("play_song 参数无效：" + err.Error()), nil
		}
		result, _, err := a.play(r, args)
		if err != nil {
			return toolError(err.Error()), nil
		}
		return toolResult(result), nil
	default:
		return nil, &rpcFault{-32602, "未知的工具：" + call.Name}
	}
}

func toolResult(value any) map[string]any {
	data, err := json.Marshal(value)
	if err != nil {
		return toolError("结果编码失败")
	}
	return map[string]any{
		"content": []map[string]any{{"type": "text", "text": string(data)}},
		"isError": false,
	}
}

func toolError(message string) map[string]any {
	return map[string]any{
		"content": []map[string]any{{"type": "text", "text": message}},
		"isError": true,
	}
}

// connectSnippets renders the copy-ready client config shown on the admin page.
// Everything goes into one block so it can be pasted in a single copy. Auth
// lines appear only when a token is configured; that page is already privileged.
func connectSnippets(base, token string) string {
	authLine, headers, curlAuth := "", "", ""
	streamNote := "票据 30 分钟有效"
	failures := "错误：409 未启用音源，502 上游解析失败"
	if token != "" {
		authLine = "\nAuth: Bearer Token (除 /api/v1/stream/<ticket> 外均需携带)"
		headers = ",\n      \"headers\": {\n        \"Authorization\": \"Bearer " + token + "\"\n      }"
		curlAuth = " -H \"Authorization: Bearer " + token + "\""
		streamNote += "，无需再带令牌"
		failures = "错误：401 未授权，409 未启用音源，502 上游解析失败"
	}
	mcp := "{\n  \"mcpServers\": {\n    \"termune\": {\n      \"type\": \"http\",\n      \"url\": \"" +
		base + "/mcp\"" + headers + "\n    }\n  }\n}"
	return "Termune LX Proxy\n" +
		"Base URL: " + base + authLine + "\n\n" +
		"MCP server (Streamable HTTP)\n" +
		mcp + "\n\n" +
		"REST examples\n" +
		"curl -G \"" + base + "/api/v1/search\"" + curlAuth +
		" --data-urlencode \"q=七里香\" -d \"platform=wy\" -d \"limit=5\"\n" +
		"curl \"" + base + "/api/v1/play?platform=wy&id=186016\"" + curlAuth + "\n" +
		"curl \"" + base + "/api/v1/stream/<ticket>\" --output song.mp3\n\n" +
		"REST parameters\n" +
		"1) 搜索歌曲  GET /api/v1/search\n" +
		"   q         歌名或关键词，必填，例如 七里香\n" +
		"   platform  wy=网易云，kw=酷我，留空=全部\n" +
		"   limit     1-30，默认 10\n" +
		"   返回 query, platforms, count, tracks[], failures\n" +
		"   tracks 每项含 platform, id, title, artist, album,\n" +
		"   duration_seconds, cover, qualities, track（track 可原样回传）\n\n" +
		"2) 取播放地址  GET /api/v1/play?platform=wy&id=186016\n" +
		"   或 POST /api/v1/play，请求体 {\"platform\":\"wy\",\"id\":\"186016\"}\n" +
		"   也可以只传 {\"track\": <上一步返回的 track>}，免去 platform 和 id\n" +
		"   返回 platform, title, artist, url, stream_url, expires_in\n" +
		"   播放时优先使用 stream_url（经代理，免防盗链）\n\n" +
		"3) 播放  GET /api/v1/stream/<ticket>\n" +
		"   支持 Range 请求，" + streamNote + "\n\n" +
		"流程：search 取 id 或 track → play 取 stream_url → 用 stream_url 播放\n" +
		failures + "\n" +
		"MCP 工具：search_songs{query,platform,limit}、play_song{platform,id,track}"
}
