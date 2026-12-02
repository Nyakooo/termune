package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"time"
)

const netease = "https://music.163.com"

func text(value any) string           { valueText, _ := value.(string); return valueText }
func object(value any) map[string]any { row, _ := value.(map[string]any); return row }
func array(value any) []any           { rows, _ := value.([]any); return rows }
func number(value any) uint64 {
	if n, ok := value.(json.Number); ok {
		v, _ := strconv.ParseUint(string(n), 10, 64)
		return v
	}
	v, _ := strconv.ParseUint(text(value), 10, 64)
	return v
}
func query(kv ...string) url.Values {
	values := url.Values{}
	for i := 0; i < len(kv); i += 2 {
		values.Set(kv[i], kv[i+1])
	}
	return values
}

func (s *engine) upstreamJSON(ctx context.Context, endpoint string, parameters url.Values, referer string) (map[string]any, error) {
	headers := http.Header{}
	if referer != "" {
		headers.Set("Referer", referer)
	}
	raw, err := s.get(ctx, endpoint, parameters, headers, 4<<20)
	if err != nil {
		return nil, err
	}
	value, err := parseInfo(string(raw))
	if err != nil {
		return nil, errors.New("上游响应格式无效")
	}
	return value, nil
}

func (s *engine) sodaPage(ctx context.Context, path string, payload any) (json.RawMessage, error) {
	body, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, "https://beta-luna.douyin.com"+path, bytes.NewReader(body))
	if err != nil {
		return nil, err
	}
	request.Header.Set("User-Agent", "Luna/19.1.0 Android")
	request.Header.Set("Content-Type", "application/json")
	raw, err := s.readUpstream(request, 4<<20)
	if err != nil {
		return nil, err
	}
	if !json.Valid(raw) {
		return nil, errors.New("汽水音乐响应格式无效")
	}
	return json.RawMessage(raw), nil
}

func parseTracks(platform string, rows []any, limit int) []track {
	tracks := make([]track, 0, min(len(rows), limit))
	for _, value := range rows[:min(len(rows), limit)] {
		row := object(value)
		var id, albumID any
		var title, artist, album string
		var seconds uint64
		qualityData := map[string]any{}
		types := []map[string]any{}
		if platform == "kw" {
			song, ok := strings.CutPrefix(text(row["MUSICRID"]), "MUSIC_")
			if !ok || song == "" {
				continue
			}
			id = song
			title, artist, album, albumID = text(row["SONGNAME"]), text(row["ARTIST"]), text(row["ALBUM"]), row["ALBUMID"]
			seconds = number(row["DURATION"])
			for _, option := range strings.Split(text(row["N_MINFO"]), ";") {
				fields := map[string]string{}
				for _, part := range strings.Split(option, ",") {
					k, v, ok := strings.Cut(part, ":")
					if ok {
						fields[k] = v
					}
				}
				key := map[string]string{"128": "128k", "320": "320k", "2000": "flac", "4000": "flac24bit"}[fields["bitrate"]]
				if key != "" {
					var size any
					if v, ok := fields["size"]; ok {
						size = v
					}
					qualityData[key] = map[string]any{"size": size}
				}
			}
			for _, key := range qualities {
				if item, ok := qualityData[key]; ok {
					types = append(types, map[string]any{"type": key, "size": object(item)["size"]})
				}
			}
		} else {
			id = row["id"]
			if number(id) == 0 {
				continue
			}
			title = text(row["name"])
			details := object(row["album"])
			album = text(details["name"])
			albumID = details["id"]
			names := []string{}
			for _, item := range array(row["artists"]) {
				if name := text(object(item)["name"]); name != "" {
					names = append(names, name)
				}
			}
			artist = strings.Join(names, "、")
			seconds = number(row["duration"]) / 1000
		}
		if title == "" {
			continue
		}
		info, _ := json.Marshal(map[string]any{"songmid": id, "name": title, "singer": artist, "albumName": album, "albumId": albumID, "source": platform, "types": types, "_types": qualityData, "interval": fmt.Sprintf("%02d:%02d", seconds/60, seconds%60), "img": object(row["album"])["picUrl"], "lrc": nil, "typeUrl": map[string]any{}})
		tracks = append(tracks, track{platform, title, artist, album, string(info)})
	}
	return tracks
}

func (s *engine) searchPlatform(ctx context.Context, platform, term string, page int) ([]track, error) {
	var data map[string]any
	var err error
	if platform == "kw" {
		data, err = s.upstreamJSON(ctx, "https://search.kuwo.cn/r.s", query("client", "kt", "all", term, "pn", strconv.Itoa(page), "rn", "30", "ft", "music", "encoding", "utf8", "rformat", "json", "vermerge", "1", "mobi", "1"), "https://www.kuwo.cn/")
	} else {
		data, err = s.upstreamJSON(ctx, netease+"/api/search/get/web", query("s", term, "type", "1", "limit", "30", "offset", strconv.Itoa(page*30)), netease+"/")
	}
	if err != nil {
		return nil, err
	}
	rows := array(data["abslist"])
	if platform == "kw" && rows == nil && text(data["TOTAL"]) != "0" {
		return nil, errors.New("酷我搜索响应格式错误")
	}
	if platform == "wy" {
		result := object(data["result"])
		rows = array(result["songs"])
		if rows == nil && result["songCount"] == nil {
			return nil, errors.New("网易云搜索响应格式错误")
		}
	}
	return parseTracks(platform, rows, 30), nil
}

func platforms(keys []string) []string {
	var out []string
	for _, key := range []string{"kw", "wy"} {
		if contains(keys, key) {
			out = append(out, key)
		}
	}
	return out
}

func (s *engine) search(ctx context.Context, requested []string, term string, page int) ([]track, [][2]string) {
	type result struct {
		tracks []track
		err    error
	}
	channels := make([]chan result, len(requested))
	for i, key := range requested {
		channels[i] = make(chan result, 1)
		go func(ch chan result, platform string) {
			tracks, err := s.searchPlatform(ctx, platform, term, page)
			ch <- result{tracks, err}
		}(channels[i], key)
	}
	tracks := []track{}
	failures := [][2]string{}
	for i, key := range requested {
		out := <-channels[i]
		if out.err == nil {
			tracks = append(tracks, out.tracks...)
		} else {
			failures = append(failures, [2]string{key, out.err.Error()})
		}
	}
	return tracks, failures
}

var styles = []string{"华语", "粤语", "摇滚", "电子", "民谣", "说唱", "工作", "运动", "学习"}

func (s *engine) playlist(ctx context.Context, id string) ([]track, error) {
	data, err := s.upstreamJSON(ctx, netease+"/api/playlist/detail", query("id", id), netease+"/")
	if err != nil {
		return nil, err
	}
	return feedTracks("wy", array(object(data["result"])["tracks"]))
}

func feedTracks(platform string, rows []any) ([]track, error) {
	tracks := parseTracks(platform, rows, 100)
	if len(tracks) == 0 {
		return nil, errors.New("没有找到可展示的歌曲")
	}
	return tracks, nil
}

func (s *engine) styleIDs(ctx context.Context, style string) ([]string, error) {
	raw, err := s.get(ctx, netease+"/discover/playlist/", query("cat", style), nil, scriptLimit)
	if err != nil {
		return nil, err
	}
	_, list, ok := strings.Cut(string(raw), `id="m-pl-container"`)
	if !ok {
		return nil, errors.New("找不到网易云风格歌单")
	}
	list, _, _ = strings.Cut(list, "</ul>")
	var ids []string
	for _, link := range strings.Split(list, `href="/playlist?id=`)[1:] {
		id, _, _ := strings.Cut(link, `"`)
		if _, err := strconv.ParseUint(id, 10, 64); err == nil && !contains(ids, id) {
			ids = append(ids, id)
		}
	}
	if len(ids) == 0 {
		return nil, errors.New("找不到网易云风格歌单")
	}
	return ids, nil
}

func dailyStyle() string {
	return styles[(time.Now().Unix()+8*3600)/86400%6]
}

func (s *engine) feed(ctx context.Context, key string) ([]track, error) {
	switch key {
	case "kuwo-short-video":
		raw, err := s.get(ctx, "https://m.kuwo.cn/newh5app/ranklist_detail/158", nil, nil, scriptLimit)
		if err != nil {
			return nil, err
		}
		return kuwoChart(string(raw))
	case "netease-rising":
		return s.playlist(ctx, "19723756")
	case "daily-style", "recommended":
		key = dailyStyle()
	}
	if !contains(styles, key) {
		return nil, errors.New("未知发现分类")
	}
	ids, err := s.styleIDs(ctx, key)
	if err != nil {
		return nil, err
	}
	return s.playlist(ctx, ids[0])
}

// Kuwo's page uses a shared table of literals. Read it as data rather than executing the page.
func kuwoChart(page string) ([]track, error) {
	_, state, ok := strings.Cut(page, "window.__NUXT__=")
	if !ok {
		return nil, errors.New("找不到酷我榜单数据")
	}
	state, _, _ = strings.Cut(state, "</script>")
	literals := map[string]string{}
	if start, ok := strings.CutPrefix(state, "(function("); ok {
		params, _, _ := strings.Cut(start, ")")
		if split := strings.LastIndex(state, "}("); split >= 0 {
			args := state[split+2:]
			for _, name := range strings.Split(params, ",") {
				args = strings.TrimSpace(args)
				if strings.HasPrefix(args, `"`) {
					var value string
					decoder := json.NewDecoder(strings.NewReader(args))
					if decoder.Decode(&value) != nil {
						break
					}
					literals[name] = value
					args = args[decoder.InputOffset():]
				} else {
					_, left, ok := strings.Cut(args, ",")
					if !ok {
						break
					}
					args = "," + left
				}
				var ok bool
				args, ok = strings.CutPrefix(strings.TrimSpace(args), ",")
				if !ok {
					break
				}
			}
		}
	}
	field := func(data, key string) string {
		_, value, ok := strings.Cut(data, key)
		if !ok {
			return ""
		}
		if strings.HasPrefix(value, `"`) {
			var result string
			_ = json.NewDecoder(strings.NewReader(value)).Decode(&result)
			return result
		}
		if index := strings.IndexAny(value, ",}"); index >= 0 {
			value = value[:index]
		}
		return literals[value]
	}
	var rows []any
	for _, part := range strings.Split(state, "]={id:")[1:] {
		id, fields, ok := strings.Cut(part, ",")
		if _, err := strconv.ParseUint(id, 10, 64); !ok || err != nil {
			continue
		}
		rows = append(rows, map[string]any{"MUSICRID": "MUSIC_" + id, "SONGNAME": field(fields, "name:"), "ARTIST": field(fields, ",artist_name:"), "ALBUM": field(fields, ",album_name:")})
	}
	return feedTracks("kw", rows)
}

type recommendation struct {
	Artists      []string
	Artist, Page int
	Seen         map[string]bool
	Platforms    []string
	Playlists    []string
	Created      time.Time
}

func artistNames(s string) []string {
	names := strings.FieldsFunc(s, func(r rune) bool { return r == '、' || r == '&' })
	out := make([]string, 0, len(names))
	for _, n := range names {
		if n = strings.TrimSpace(n); n != "" {
			out = append(out, n)
		}
	}
	return out
}
func songKey(t track) string {
	names := artistNames(strings.ToLower(t.Artist))
	sort.Strings(names)
	return strings.TrimSpace(strings.ToLower(t.Title)) + "\x00" + strings.Join(names, "、")
}
func startRecommendation(tracks []track, enabled []string) recommendation {
	r := recommendation{Seen: map[string]bool{}, Platforms: enabled, Created: time.Now()}
	counts := map[string]int{}
	for _, t := range tracks {
		key := songKey(t)
		if r.Seen[key] {
			continue
		}
		r.Seen[key] = true
		for _, a := range artistNames(t.Artist) {
			counts[a]++
		}
	}
	for key := range counts {
		r.Artists = append(r.Artists, key)
	}
	sort.Slice(r.Artists, func(i, j int) bool {
		a, b := r.Artists[i], r.Artists[j]
		if counts[a] == counts[b] {
			return a < b
		}
		return counts[a] > counts[b]
	})
	if len(r.Platforms) == 0 {
		r.Platforms = []string{"kw", "wy"}
	}
	return r
}
func (s *engine) nextRecommendation(ctx context.Context, r recommendation) (any, error) {
	tracks := []track{}
	done := false
	for attempt := 0; attempt < 3 && r.Artist < len(r.Artists) && len(tracks) == 0; attempt++ {
		name := r.Artists[r.Artist]
		found, failures := s.search(ctx, r.Platforms, name, r.Page)
		if len(failures) == len(r.Platforms) {
			return nil, errors.New(failures[0][1])
		}
		counts := map[string]int{}
		matched := false
		for _, t := range found {
			counts[t.Platform]++
			for _, a := range artistNames(t.Artist) {
				if !strings.EqualFold(a, name) {
					continue
				}
				matched = true
				k := songKey(t)
				if !r.Seen[k] {
					r.Seen[k] = true
					tracks = append(tracks, t)
				}
				break
			}
		}
		if matched && (counts["kw"] >= 30 || counts["wy"] >= 30) {
			r.Page++
		} else {
			r.Artist++
			r.Page = 0
		}
	}
	if len(tracks) == 0 && r.Artist >= len(r.Artists) {
		if !contains(r.Platforms, "wy") {
			var err error
			tracks, err = s.feed(ctx, "kuwo-short-video")
			if err != nil {
				return nil, err
			}
			done = true
			fresh := tracks[:0]
			for _, t := range tracks {
				if k := songKey(t); !r.Seen[k] {
					r.Seen[k] = true
					fresh = append(fresh, t)
				}
			}
			tracks = fresh
		} else {
			if r.Playlists == nil {
				ids, err := s.styleIDs(ctx, dailyStyle())
				if err != nil {
					return nil, err
				}
				r.Playlists = ids
			}
			for attempt := 0; attempt < 3 && len(r.Playlists) > 0 && len(tracks) == 0; attempt++ {
				found, err := s.playlist(ctx, r.Playlists[0])
				if err != nil {
					return nil, err
				}
				r.Playlists = r.Playlists[1:]
				for _, t := range found {
					if k := songKey(t); !r.Seen[k] {
						r.Seen[k] = true
						tracks = append(tracks, t)
					}
				}
			}
			done = len(r.Playlists) == 0
		}
	}
	var next any
	if !done {
		key := newTicket()
		r.Created = time.Now()
		s.mu.Lock()
		for id, item := range s.recommendations {
			if time.Since(item.Created) > 30*time.Minute {
				delete(s.recommendations, id)
			}
		}
		if len(s.recommendations) >= 64 {
			for id := range s.recommendations {
				delete(s.recommendations, id)
				break
			}
		}
		s.recommendations[key] = r
		s.mu.Unlock()
		next = key
	}
	return map[string]any{"tracks": s.sign(tracks), "next": next}, nil
}

func (s *engine) lyrics(ctx context.Context, platform string, id any) string {
	if platform == "wy" {
		data, err := s.upstreamJSON(ctx, netease+"/api/song/lyric", query("id", fmt.Sprint(id), "lv", "1"), "")
		if err != nil {
			return ""
		}
		return text(object(data["lrc"])["lyric"])
	}
	raw, err := s.upstreamJSON(ctx, "https://m.kuwo.cn/newh5/singles/songinfoandlrc", query("musicId", fmt.Sprint(id)), "")
	if err != nil {
		return ""
	}
	var lines []string
	for _, v := range array(object(raw["data"])["lrclist"]) {
		row := object(v)
		secs, err := strconv.ParseFloat(fmt.Sprint(row["time"]), 64)
		if err == nil && secs >= 0 && secs < 1e9 {
			lines = append(lines, fmt.Sprintf("[%02d:%05.2f]%s", int(secs/60), secs-float64(int(secs/60))*60, text(row["lineLyric"])))
		}
	}
	return strings.Join(lines, "\n")
}

func (s *engine) call(ctx context.Context, c cloudCall) (any, error) {
	switch c.Operation {
	case "status":
		source, ok := s.active()
		if !ok {
			return map[string]any{"source": nil, "capabilities": nil}, nil
		}
		result, err := s.runScript(ctx, source, nil, "")
		if err != nil {
			return nil, err
		}
		return map[string]any{"source": source.Name, "capabilities": result.capabilities}, nil
	case "search":
		enabled := platforms(c.Platforms)
		if len(enabled) == 0 || strings.TrimSpace(c.Query) == "" || len(c.Query) > 1024 {
			return nil, errors.New("搜索条件无效")
		}
		tracks, failures := s.search(ctx, enabled, c.Query, 0)
		return []any{s.sign(tracks), failures}, nil
	case "feed":
		tracks, err := s.feed(ctx, c.Key)
		if err != nil {
			return nil, err
		}
		return s.sign(tracks), nil
	case "soda_playlists":
		return s.sodaPage(ctx, "/luna/discover/mix", map[string]any{
			"block_type": "discover_playlist", "sub_channel_id": c.Channel, "count": 20,
		})
	case "soda_playlist":
		if c.PlaylistID == "" || len(c.PlaylistID) > 32 || strings.Trim(c.PlaylistID, "0123456789") != "" || len(c.Cursor) > 1024 {
			return nil, errors.New("汽水歌单请求参数无效")
		}
		return s.sodaPage(ctx, "/luna/playlist/detail", map[string]any{
			"playlist_id": c.PlaylistID, "cursor": c.Cursor, "count": 30,
		})
	case "artists":
		data, err := s.upstreamJSON(ctx, netease+"/api/toplist/artist", query("type", "1"), "")
		if err != nil {
			return nil, err
		}
		rows := array(object(data["list"])["artists"])
		if rows == nil {
			return nil, errors.New("网易云歌手榜响应格式错误")
		}
		result := []map[string]any{}
		for _, raw := range rows {
			row := object(raw)
			id := number(row["id"])
			name := text(row["name"])
			if id > 0 && name != "" {
				result = append(result, map[string]any{"id": id, "name": name})
			}
		}
		return result, nil
	case "artist":
		data, err := s.upstreamJSON(ctx, netease+"/api/artist/"+strconv.FormatUint(c.ID, 10), nil, "")
		if err != nil {
			return nil, err
		}
		tracks, err := feedTracks("wy", array(data["hotSongs"]))
		if err != nil {
			return nil, err
		}
		return s.sign(tracks), nil
	case "recommend":
		return s.nextRecommendation(ctx, startRecommendation(c.Tracks, platforms(c.Platforms)))
	case "more":
		s.mu.Lock()
		r, ok := s.recommendations[c.Ticket]
		delete(s.recommendations, c.Ticket)
		s.mu.Unlock()
		if !ok || time.Since(r.Created) > 30*time.Minute {
			return nil, errors.New("推荐会话已过期，请刷新发现页")
		}
		return s.nextRecommendation(ctx, r)
	case "lyrics":
		info, err := s.verified(c.Track)
		if err != nil {
			return nil, err
		}
		return s.lyrics(ctx, c.Track.Platform, info["songmid"]), nil
	case "play":
		if _, err := s.verified(c.Track); err != nil {
			return nil, err
		}
		if _, ok := s.active(); !ok {
			return nil, errors.New("服务器还没有启用音源")
		}
		key := newTicket()
		s.mu.Lock()
		for id, item := range s.audioTickets {
			if time.Since(item.Created) > 30*time.Minute {
				delete(s.audioTickets, id)
			}
		}
		if len(s.audioTickets) >= 64 {
			for id := range s.audioTickets {
				delete(s.audioTickets, id)
				break
			}
		}
		candidate := c.Track
		s.audioTickets[key] = playback{Track: &candidate, Created: time.Now()}
		s.mu.Unlock()
		return key, nil
	default:
		return nil, errors.New("未知云端音源操作")
	}
}
