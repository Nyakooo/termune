package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/subtle"
	_ "embed"
	"encoding/json"
	"errors"
	"fmt"
	"html/template"
	"io"
	"log"
	"math"
	"net"
	"net/http"
	"net/http/httputil"
	"net/netip"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

//go:embed admin.html
var adminHTML string

var adminPage = template.Must(template.New("admin").Parse(adminHTML))

type bandwidth struct {
	mu   sync.Mutex
	kbps int
	path string
}

func shape(kbps int) error {
	output, err := exec.Command("tc", "qdisc", "replace", "dev", "eth0", "root", "tbf",
		"rate", fmt.Sprintf("%dkbit", kbps), "burst", "4kb", "latency", "200ms").CombinedOutput()
	if err != nil {
		return fmt.Errorf("tc: %w: %s", err, output)
	}
	return nil
}

func parseRate(value string) (int, error) {
	mbps, err := strconv.ParseFloat(strings.TrimSpace(value), 64)
	if err != nil || math.IsNaN(mbps) || mbps < 0.05 || mbps > 1000 {
		return 0, errors.New("请输入 0.1 到 1000 Mbps 之间的数值")
	}
	return int(math.Round(mbps*10)) * 100, nil
}

func (b *bandwidth) save(kbps int) error {
	file, err := os.CreateTemp(filepath.Dir(b.path), ".bandwidth-")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	_, err = fmt.Fprintln(file, float64(kbps)/1000)
	closeErr := file.Close()
	if err = errors.Join(err, closeErr); err != nil {
		return err
	}
	if err = shape(kbps); err != nil {
		return err
	}
	if err = os.Rename(file.Name(), b.path); err != nil {
		if rollbackErr := shape(b.kbps); rollbackErr != nil {
			log.Fatalf("restore bandwidth after failed save: %v", rollbackErr)
		}
		return err
	}
	b.kbps = kbps
	return nil
}

const engineURL = "http://127.0.0.1:18196"

type sourceRow struct {
	Index  int
	Name   string
	Active bool
}

var engineClient = &http.Client{Timeout: 35 * time.Second}

func manageSources(ctx context.Context, operation map[string]any) ([]sourceRow, error) {
	data, err := json.Marshal(operation)
	if err != nil {
		return nil, err
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, engineURL+"/manage", bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	response, err := engineClient.Do(request)
	if err != nil {
		return nil, errors.New("音源引擎暂时不可用")
	}
	defer response.Body.Close()
	decoder := json.NewDecoder(io.LimitReader(response.Body, 64<<10))
	if response.StatusCode != http.StatusOK {
		var failure struct{ Error string }
		if decoder.Decode(&failure) == nil && failure.Error != "" {
			return nil, errors.New(failure.Error)
		}
		return nil, errors.New("音源操作失败")
	}
	var rows []sourceRow
	err = decoder.Decode(&rows)
	return rows, err
}

func (b *bandwidth) admin(password, token, session string) http.HandlerFunc {
	started := time.Now()
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("X-Frame-Options", "DENY")
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		sample := r.Method == http.MethodGet && r.URL.Query().Get("bandwidth") == "live"
		if r.Method == http.MethodPost {
			r.Body = http.MaxBytesReader(w, r.Body, 4<<20)
			if r.ParseForm() != nil || r.PostForm.Get("token") != token {
				http.Error(w, "请求无效", http.StatusBadRequest)
				return
			}
		}
		cookie, cookieErr := r.Cookie("lx_admin")
		if password != "" && (cookieErr != nil ||
			subtle.ConstantTimeCompare([]byte(cookie.Value), []byte(session)) != 1) {
			if sample {
				http.Error(w, "需要登录", http.StatusUnauthorized)
				return
			}
			message := ""
			if r.Method == http.MethodPost {
				if subtle.ConstantTimeCompare([]byte(password), []byte(r.PostForm.Get("password"))) == 1 {
					http.SetCookie(w, &http.Cookie{
						Name: "lx_admin", Value: session, Path: "/", HttpOnly: true,
						SameSite: http.SameSiteStrictMode, Secure: r.TLS != nil,
					})
					http.Redirect(w, r, "/", http.StatusSeeOther)
					return
				}
				w.WriteHeader(http.StatusUnauthorized)
				message = "密码错误"
			}
			if err := adminPage.Execute(w, struct {
				Login          bool
				Token, Message string
			}{true, token, message}); err != nil {
				log.Printf("render login: %v", err)
			}
			return
		}
		if sample {
			b.liveBandwidth(w, started)
			return
		}
		message := ""
		messageStatus := http.StatusOK
		operation := map[string]any{"operation": "list"}
		switch r.Method {
		case http.MethodGet:
		case http.MethodPost:
			switch action := r.PostForm.Get("action"); action {
			case "import":
				operation = map[string]any{"operation": action, "origin": strings.TrimSpace(r.PostForm.Get("origin")), "script": r.PostForm.Get("script")}
			case "enable", "delete":
				index, err := strconv.Atoi(r.PostForm.Get("index"))
				if err != nil || index < 0 {
					http.Error(w, "音源编号无效", http.StatusBadRequest)
					return
				}
				operation = map[string]any{"operation": action, "index": index}
			default:
				kbps, err := parseRate(r.PostForm.Get("mbps"))
				if err != nil {
					messageStatus = http.StatusBadRequest
					message = err.Error()
				} else {
					b.mu.Lock()
					err := b.save(kbps)
					b.mu.Unlock()
					if err != nil {
						log.Printf("save bandwidth: %v", err)
						messageStatus = http.StatusInternalServerError
						message = "保存失败，请检查服务日志"
					} else {
						message = "已保存并应用"
					}
				}
			}
		default:
			w.Header().Set("Allow", "GET, POST")
			http.Error(w, "不支持此方法", http.StatusMethodNotAllowed)
			return
		}
		sources, err := manageSources(r.Context(), operation)
		if err != nil {
			if message == "" {
				message = err.Error()
				messageStatus = http.StatusBadRequest
			}
			if operation["operation"] != "list" {
				sources, _ = manageSources(r.Context(), map[string]any{"operation": "list"})
			}
		} else if operation["operation"] != "list" {
			message = "音源设置已更新"
		}
		b.mu.Lock()
		rate := b.kbps
		b.mu.Unlock()
		if messageStatus != http.StatusOK {
			w.WriteHeader(messageStatus)
		}
		if err := adminPage.Execute(w, struct {
			Login                bool
			Rate, Token, Message string
			Sources              []sourceRow
		}{
			Rate:    strconv.FormatFloat(float64(rate)/1000, 'f', 1, 64),
			Token:   token,
			Message: message,
			Sources: sources,
		}); err != nil {
			log.Printf("render admin: %v", err)
		}
	}
}

func (b *bandwidth) liveBandwidth(w http.ResponseWriter, started time.Time) {
	counter, err := os.ReadFile("/sys/class/net/eth0/statistics/tx_bytes")
	if err != nil {
		http.Error(w, "无法读取带宽", http.StatusServiceUnavailable)
		return
	}
	bytes, err := strconv.ParseUint(strings.TrimSpace(string(counter)), 10, 64)
	if err != nil {
		http.Error(w, "无法读取带宽", http.StatusServiceUnavailable)
		return
	}
	b.mu.Lock()
	limit := b.kbps
	b.mu.Unlock()
	cpu := readCounter("/sys/fs/cgroup/cpu.stat", "usage_usec")
	if cpu == nil {
		cpu = readCounter("/sys/fs/cgroup/cpuacct/cpuacct.usage", "")
		if cpu == nil {
			cpu = readCounter("/sys/fs/cgroup/cpu,cpuacct/cpuacct.usage", "")
		}
		if cpu != nil {
			*cpu /= 1000
		}
	}
	memory := readCounter("/sys/fs/cgroup/memory.current", "")
	if memory == nil {
		memory = readCounter("/sys/fs/cgroup/memory/memory.usage_in_bytes", "")
	}
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(struct {
		Bytes       uint64  `json:"bytes"`
		TimeMs      int64   `json:"timeMs"`
		Limit       int     `json:"limitKbps"`
		CPUUsec     *uint64 `json:"cpuUsec,omitempty"`
		MemoryBytes *uint64 `json:"memoryBytes,omitempty"`
	}{bytes, time.Since(started).Milliseconds(), limit, cpu, memory})
}

func readCounter(path, key string) *uint64 {
	raw, err := os.ReadFile(path)
	if err != nil {
		return nil
	}
	value := strings.TrimSpace(string(raw))
	if key != "" {
		for _, line := range strings.Split(value, "\n") {
			if found, ok := strings.CutPrefix(line, key+" "); ok {
				value = found
				break
			}
		}
	}
	number, err := strconv.ParseUint(value, 10, 64)
	if err != nil {
		return nil
	}
	return &number
}

var sharedIPv4 = netip.MustParsePrefix("100.64.0.0/10")

func publicDial(ctx context.Context, network, addr string) (net.Conn, error) {
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	host, port, err := net.SplitHostPort(addr)
	if err != nil {
		return nil, err
	}
	if port != "80" && port != "443" {
		return nil, errors.New("upstream port denied")
	}
	addresses, err := net.DefaultResolver.LookupNetIP(ctx, "ip", host)
	if err != nil {
		return nil, err
	}
	dialer := net.Dialer{}
	for _, address := range addresses {
		ip := address.Unmap()
		if !ip.IsGlobalUnicast() || ip.IsPrivate() || sharedIPv4.Contains(ip) {
			continue
		}
		conn, err := dialer.DialContext(ctx, network, net.JoinHostPort(ip.String(), port))
		if err == nil {
			return conn, nil
		}
	}
	return nil, errors.New("public upstream unavailable")
}

type proxy struct {
	transport *http.Transport
	admin     http.Handler
	cloud     http.Handler
}

func (p proxy) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method == http.MethodConnect || r.URL.IsAbs() {
		p.forward(w, r)
		return
	}
	if r.URL.Path == "/api/lx" || strings.HasPrefix(r.URL.Path, "/api/lx/audio/") {
		p.cloud.ServeHTTP(w, r)
		return
	}
	if r.URL.Path != "/" {
		http.NotFound(w, r)
		return
	}
	p.admin.ServeHTTP(w, r)
}

func (p proxy) forward(w http.ResponseWriter, r *http.Request) {
	if r.Method == http.MethodConnect {
		upstream, err := p.transport.DialContext(r.Context(), "tcp", r.Host)
		if err != nil {
			http.Error(w, "Upstream unavailable", http.StatusBadGateway)
			return
		}
		defer upstream.Close()
		client, buffered, err := http.NewResponseController(w).Hijack()
		if err != nil {
			return
		}
		defer client.Close()
		if _, err := buffered.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n"); err != nil {
			return
		}
		if err := buffered.Flush(); err != nil {
			return
		}
		done := make(chan struct{})
		go func() {
			defer close(done)
			_, _ = io.Copy(upstream, buffered)
			_ = upstream.(*net.TCPConn).CloseWrite()
		}()
		_, _ = io.Copy(client, upstream)
		_ = client.Close()
		_ = upstream.Close()
		<-done
		return
	}

	if r.URL.Scheme != "http" || r.URL.Host == "" || r.URL.User != nil {
		http.Error(w, "Absolute HTTP URL required", http.StatusBadRequest)
		return
	}
	request := r.Clone(r.Context())
	request.RequestURI = ""
	request.Host = r.URL.Host
	removeHopHeaders(request.Header)
	response, err := p.transport.RoundTrip(request)
	if err != nil {
		http.Error(w, "Upstream unavailable", http.StatusBadGateway)
		return
	}
	defer response.Body.Close()
	removeHopHeaders(response.Header)
	for key, values := range response.Header {
		w.Header()[key] = values
	}
	w.WriteHeader(response.StatusCode)
	_, _ = io.Copy(w, response.Body)
}

func removeHopHeaders(headers http.Header) {
	for _, value := range headers.Values("Connection") {
		for _, name := range strings.Split(value, ",") {
			headers.Del(strings.TrimSpace(name))
		}
	}
	for _, name := range []string{"Connection", "Proxy-Connection", "Keep-Alive",
		"Proxy-Authenticate", "Proxy-Authorization", "Te", "Trailer", "Transfer-Encoding", "Upgrade"} {
		headers.Del(name)
	}
}

func startEngine() *httputil.ReverseProxy {
	command := exec.Command("/usr/local/bin/termune", "--lx-server")
	command.Env = append(os.Environ(), "LX_ENGINE_ADDRESS=127.0.0.1:18196", "LX_DATA_DIR=/data")
	command.Stdout, command.Stderr = os.Stdout, os.Stderr
	if err := command.Start(); err != nil {
		log.Fatal(err)
	}
	go func() { log.Fatalf("LX engine stopped: %v", command.Wait()) }()
	client := &http.Client{Timeout: 300 * time.Millisecond}
	for i := 0; i < 50; i++ {
		response, err := client.Get(engineURL)
		if err == nil {
			response.Body.Close()
			engine, _ := url.Parse(engineURL)
			proxy := httputil.NewSingleHostReverseProxy(engine)
			proxy.FlushInterval = 100 * time.Millisecond
			return proxy
		}
		time.Sleep(100 * time.Millisecond)
	}
	log.Fatal("LX engine did not start")
	return nil
}

func main() {
	var p proxy
	p.transport = &http.Transport{
		DialContext: publicDial, DisableCompression: true,
		ResponseHeaderTimeout: 15 * time.Second, IdleConnTimeout: 60 * time.Second,
	}
	b := bandwidth{kbps: 1000, path: "/data/bandwidth"}
	saved, err := os.ReadFile(b.path)
	if err == nil {
		b.kbps, err = parseRate(string(saved))
	}
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		log.Fatal(err)
	}
	if err := shape(b.kbps); err != nil {
		log.Fatal(err)
	}
	p.cloud = startEngine()
	p.admin = b.admin(os.Getenv("LX_ADMIN_PASSWORD"), rand.Text(), rand.Text())
	server := &http.Server{
		Addr: ":18195", Handler: p, ReadHeaderTimeout: 10 * time.Second,
		IdleTimeout: 60 * time.Second, MaxHeaderBytes: 64 << 10,
	}
	log.Printf("proxy and admin listening on %s at %d kbps", server.Addr, b.kbps)
	log.Fatal(server.ListenAndServe())
}
