using System;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace DeskLab {
 internal sealed class WebSocketTunnel:IDisposable {
    readonly TcpListener listener;
    readonly int targetPort;
    readonly HashSet<TcpClient> clients=new HashSet<TcpClient>();
    bool stopped;
    public WebSocketTunnel(int port,int target){
        targetPort=target;
        listener=new TcpListener(IPAddress.Loopback,port);
        listener.Start(128);
        Task.Run(Accept);
    }

    async Task Accept(){
        while(true){
            TcpClient client;
            try{client=await listener.AcceptTcpClientAsync();}
            catch(ObjectDisposedException){return;}
            catch(SocketException){return;}
            lock(clients){
                if(stopped){client.Close();return;}
                clients.Add(client);
            }
            _=Task.Run(()=>Handle(client));
        }
    }

    // Consume exactly the HTTP headers. The first masked frame may already
    // follow the delimiter in the same TCP segment.
    static async Task<string> ReadKey(NetworkStream input){
        var header=new byte[16384];
        for(int n=0;n<header.Length;n++){
            if(await input.ReadAsync(header,n,1)==0)throw new EndOfStreamException();
            if(n<3||header[n-3]!=13||header[n-2]!=10||header[n-1]!=13||header[n]!=10)continue;
            var lines=Encoding.ASCII.GetString(header,0,n+1).Split(new[]{"\r\n"},StringSplitOptions.None);
            const string field="Sec-WebSocket-Key:";
            foreach(var line in lines){
                if(line.StartsWith(field,StringComparison.OrdinalIgnoreCase))
                    return line.Substring(field.Length).Trim();
            }
            break;
        }
        return null;
    }

    static async Task<bool> Upgrade(NetworkStream input){
        var key=await ReadKey(input);
        if(string.IsNullOrEmpty(key)){
            var bad=Encoding.ASCII.GetBytes("HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
            await input.WriteAsync(bad,0,bad.Length);
            return false;
        }
        string accept;
        using(var sha=SHA1.Create()){
            var bytes=Encoding.ASCII.GetBytes(key+"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
            accept=Convert.ToBase64String(sha.ComputeHash(bytes));
        }
        var ok=Encoding.ASCII.GetBytes("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"+
            "Connection: Upgrade\r\nSec-WebSocket-Accept: "+accept+"\r\n\r\n");
        await input.WriteAsync(ok,0,ok.Length);
        return true;
    }

    async Task Handle(TcpClient client){
        string stage="ws-upgrade";
        try{
            using(client)
            using(var backend=new TcpClient()){
                client.NoDelay=true;
                var input=client.GetStream();
                using(var deadline=new CancellationTokenSource(TimeSpan.FromSeconds(10)))
                using(deadline.Token.Register(client.Close)){
                    if(!await Upgrade(input))return;
                }
                stage="ws-backend";
                await backend.ConnectAsync(IPAddress.Loopback,targetPort);
                backend.NoDelay=true;
                var net=backend.GetStream();
                stage="ws-forward";
                // ManagedWebSocket handles masking, continuation frames and
                // Ping/Pong and serializes complete frames on the wire.
                using(var ws=WebSocket.CreateFromStream(input,true,null,Timeout.InfiniteTimeSpan))
                using(var writer=new SemaphoreSlim(1,1)){
                    await RelayPipe.Run("ws",client,backend,
                        progress=>Upload(ws,net,writer,progress),
                        progress=>Download(net,ws,writer,progress));
                }
            }
        }catch(Exception e){
            Console.Error.WriteLine($"Relay stage={stage} error={e.GetType().Name}");
        }finally{
            lock(clients)clients.Remove(client);
        }
    }

    static async Task Upload(WebSocket ws,NetworkStream net,SemaphoreSlim writer,Action progress){
        var data=new ArraySegment<byte>(new byte[32768]);
        while(true){
            var part=await ws.ReceiveAsync(data,CancellationToken.None);
            if(part.MessageType==WebSocketMessageType.Close){
                await Finish(ws,writer,part.CloseStatus??WebSocketCloseStatus.NormalClosure);
                return;
            }
            if(part.MessageType!=WebSocketMessageType.Binary){
                await Finish(ws,writer,WebSocketCloseStatus.InvalidMessageType);
                return;
            }
            // The backend is a byte stream. Forward each decoded piece without
            // buffering an entire WebSocket message, regardless of FIN.
            if(part.Count>0){
                await net.WriteAsync(data.Array,0,part.Count);
                progress();
            }
        }
    }

    static async Task Download(NetworkStream net,WebSocket ws,SemaphoreSlim writer,Action progress){
        var data=new byte[60000];
        int count;
        while((count=await net.ReadAsync(data,0,data.Length))>0){
            await writer.WaitAsync();
            try{
                if(ws.State==WebSocketState.Open){
                    await ws.SendAsync(new ArraySegment<byte>(data,0,count),WebSocketMessageType.Binary,true,CancellationToken.None);
                    progress();
                }
            }finally{writer.Release();}
        }
        await Finish(ws,writer,WebSocketCloseStatus.NormalClosure);
    }

    static async Task Finish(WebSocket ws,SemaphoreSlim writer,WebSocketCloseStatus status){
        using(var deadline=new CancellationTokenSource(TimeSpan.FromSeconds(2))){
            await writer.WaitAsync(deadline.Token);
            try{
                if(ws.State==WebSocketState.Open||ws.State==WebSocketState.CloseReceived)
                    await ws.CloseOutputAsync(status,null,deadline.Token);
            }finally{writer.Release();}
        }
    }

    public void Dispose(){
        TcpClient[] active;
        lock(clients){
            if(stopped)return;
            stopped=true;
            listener.Stop();
            active=new TcpClient[clients.Count];
            clients.CopyTo(active);
        }
        foreach(var client in active)client.Close();
    }
 }
}
