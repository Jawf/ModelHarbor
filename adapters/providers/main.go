// Single-operation adapter. Only stdin/stdout carry private account data.
package main

import (
	"modelharbor/adapters/providers/internal/model"
	"modelharbor/adapters/providers/internal/provider"
	"modelharbor/adapters/providers/internal/provider/doubao"
	"modelharbor/adapters/providers/internal/provider/qoder"
	"modelharbor/adapters/providers/internal/provider/qwen"
	"modelharbor/adapters/providers/internal/provider/qwenwork"
	"modelharbor/adapters/providers/internal/provider/trae"
	"modelharbor/adapters/providers/internal/provider/workbuddy"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"
)

func selectProvider(id string) provider.Provider {
	switch id {
	case "workbuddy":
		return workbuddy.New("cn")
	case "workbuddy-intl":
		return workbuddy.New("global")
	case "qwen":
		return qwen.New(0)
	case "trae", "trae-legacy":
		return trae.New()
	case "qoder-intl":
		return qoder.New("intl")
	case "qwenwork":
		return qwenwork.New()
	case "doubao":
		return doubao.New(0, 0)
	}
	return nil
}

type request struct {
	ID, Op, Token string
	Account       *model.Account
	Body          json.RawMessage
}

func emit(v any) {
	if json.NewEncoder(os.Stdout).Encode(v) != nil {
		os.Exit(1)
	}
}
func main() {
	var in request
	if json.NewDecoder(os.Stdin).Decode(&in) != nil {
		return
	}
	p := selectProvider(in.ID)
	if p == nil {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
	defer cancel()
	a := in.Account
	switch in.Op {
	case "login":
		if in.ID == "qwen" {
			return
		}
		a = login(ctx, p, in.ID)
	case "import":
		token := strings.TrimSpace(in.Token)
		switch in.ID {
		case "qwen":
			raw, _ := json.Marshal(map[string]string{"token": token})
			token = string(raw)
		case "qoder-intl":
			token = "global:" + strings.TrimPrefix(token, "global:")
		default:
			return
		}
		var err error
		a, err = p.ImportCredential(ctx, token)
		if err != nil {
			return
		}
	case "models", "chat":
		if a == nil || a.Provider != p.ID() {
			return
		}
		updated, err := p.RefreshToken(ctx, a)
		if err != nil {
			return
		}
		if updated {
			emit(map[string]any{"refresh": a})
		}
		if in.Op == "models" {
			ms, err := p.Models(ctx, a)
			if err != nil {
				return
			}
			out := []model.ModelInfo{}
			for _, m := range ms {
				if m.Kind == "" || m.Kind == "chat" {
					out = append(out, m)
				}
			}
			emit(map[string]any{"models": out})
			return
		}
		chat(ctx, p, a, in.Body)
		return
	default:
		return
	}
	if a != nil && a.Provider == p.ID() && a.UID != "" {
		emit(map[string]any{"account": a})
	}
}
func chat(ctx context.Context, p provider.Provider, a *model.Account, body []byte) {
	var args struct {
		Model  string
		Stream bool
	}
	if json.Unmarshal(body, &args) != nil || args.Model == "" {
		return
	}
	res, err := p.ChatStream(ctx, a, args.Model, body)
	if err == nil && res != nil && res.Err != nil {
		err = res.Err
	}
	if err != nil {
		status := 502
		switch provider.AsError(err).Kind {
		case provider.ErrAuth:
			status = 403
		case provider.ErrQuota, provider.ErrRate:
			status = 429
		}
		emit(map[string]int{"status": status})
		return
	}
	if res == nil || res.Body == nil {
		return
	}
	defer res.Body.Close()
	if res.Status >= 400 {
		return
	}
	sse := strings.HasPrefix(res.ContentType, "text/event-stream")
	if !args.Stream && sse {
		raw, _, _, err := provider.AggregateOpenAISSE(res.Body, args.Model)
		if err != nil {
			return
		}
		emit(map[string]int{"status": 200})
		os.Stdout.Write(raw)
		return
	}
	if args.Stream != sse {
		return
	}
	emit(map[string]int{"status": 200})
	if _, err := io.Copy(os.Stdout, res.Body); err != nil {
		os.Exit(1)
	}
}

func login(ctx context.Context, p provider.Provider, id string) *model.Account {
	var sess *model.LoginSession
	var err error
	base := ""
	var listener net.Listener
	if id == "trae" || id == "trae-legacy" || id == "doubao" {
		listener, err = net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			return nil
		}
		defer listener.Close()
		var nonce [24]byte
		if _, err = rand.Read(nonce[:]); err != nil {
			return nil
		}
		path := "/" + hex.EncodeToString(nonce[:])
		base = "http://" + listener.Addr().String() + path
		mux := http.NewServeMux()
		if t, ok := p.(*trae.Provider); ok {
			mode := "doubao"
			if id == "trae-legacy" {
				mode = "legacy"
			}
			sess, err = t.StartLoginWithMode(ctx, base, mode)
			mux.HandleFunc("GET "+path+"/authorize", func(w http.ResponseWriter, r *http.Request) {
				q := r.URL.Query()
				// Never let a callback select the token exchange host.
				q.Del("host")
				if !validTrace(q, sess.ID) {
					http.Error(w, "Invalid state", 400)
					return
				}
				if _, e := t.HandleCallback(q); e != nil {
					http.Error(w, "Authorization failed", 400)
					return
				}
				io.WriteString(w, "请返回模型港查看授权结果。")
			})
		} else {
			sess, err = p.StartLogin(ctx, base)
			mux.HandleFunc("GET "+path+"/doubao/qrlogin", func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Query().Get("sid") != sess.ID {
					http.NotFound(w, r)
					return
				}
				img, remote, ok := p.(*doubao.Provider).QRLoginImage(sess.ID)
				if !ok {
					http.NotFound(w, r)
					return
				}
				if len(img) == 0 {
					u, e := url.Parse(remote)
					if e != nil || u.Scheme != "https" || u.User != nil || !(u.Hostname() == "www.doubao.com" || strings.HasSuffix(u.Hostname(), ".byteimg.com") || strings.HasSuffix(u.Hostname(), ".doubao.com")) {
						http.Error(w, "QR unavailable", 502)
						return
					}
					http.Redirect(w, r, u.String(), http.StatusFound)
					return
				}
				kind := http.DetectContentType(img)
				if !strings.HasPrefix(kind, "image/") {
					http.Error(w, "QR unavailable", 502)
					return
				}
				w.Header().Set("Content-Type", kind)
				w.Header().Set("Refresh", "8")
				w.Write(img)
			})
		}
		if err != nil || sess == nil {
			return nil
		}
		srv := &http.Server{ReadHeaderTimeout: 5 * time.Second, Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Host != listener.Addr().String() {
				http.NotFound(w, r)
				return
			}
			w.Header().Set("Cache-Control", "no-store")
			w.Header().Set("Content-Security-Policy", "default-src 'none'; frame-ancestors 'none'")
			w.Header().Set("Referrer-Policy", "no-referrer")
			mux.ServeHTTP(w, r)
		})}
		go srv.Serve(listener)
		defer srv.Close()
	} else {
		sess, err = p.StartLogin(ctx, base)
	}
	if err != nil || sess == nil {
		return nil
	}
	emit(map[string]string{"url": sess.URL})
	for {
		select {
		case <-ctx.Done():
			return nil
		case <-time.After(3 * time.Second):
		}
		res, e := p.PollLogin(ctx, sess)
		if e != nil || res == nil || res.Status == model.LoginFailed {
			return nil
		}
		if res.Status == model.LoginDone {
			return res.Account
		}
	}
}

func validTrace(q url.Values, expected string) bool {
	values := append(q["login_trace_id"], q["loginTraceID"]...)
	return expected != "" && len(values) == 1 && values[0] == expected
}
