using System;
using System.Net;
using System.IO;
using System.Net.Sockets;
using System.Net.Security;
using System.Linq;
using System.Collections.Generic;
using System.Security.Cryptography.X509Certificates;
using System.Security.Authentication;
using System.Threading;
using System.Threading.Tasks;
using System.Text;
using System.Diagnostics;

namespace DeskLab {
 // Only the WebSocket front end needs a byte pipe to the local TLS listener.
 // The hub itself only exchanges fixed-size match records.
 internal static class RelayPipe {
    const int IdleMs=45000;

    static async Task<string> Pump(string direction,Func<Action,Task> run,Action progress){
        try{
            await run(progress);
            return direction+" eof";
        }catch(Exception e){return direction+" "+e.GetType().Name;}
    }

    internal static async Task Run(string stage,TcpClient front,TcpClient back,
                                   Func<Action,Task> up,Func<Action,Task> down){
        var elapsed=Stopwatch.StartNew();
        long lastUp=0,lastDown=0;
        async Task<string> Watch(CancellationToken stop){
            while(true){
                long a=Interlocked.Read(ref lastUp),b=Interlocked.Read(ref lastDown);
                long remaining=IdleMs+Math.Min(a,b)-elapsed.ElapsedMilliseconds;
                if(remaining<=0)return (a<=b?"up":"down")+" stalled";
                await Task.Delay((int)remaining,stop);
            }
        }
        using(var stop=new CancellationTokenSource()){
            var watch=Watch(stop.Token);
            var send=Pump("up",up,()=>Interlocked.Exchange(ref lastUp,elapsed.ElapsedMilliseconds));
            var receive=Pump("down",down,()=>Interlocked.Exchange(ref lastDown,elapsed.ElapsedMilliseconds));
            var first=await Task.WhenAny(send,receive,watch);
            stop.Cancel();
            front.Close();
            back.Close();
            // Closing sockets releases pending reads and writes. Observe both
            // tasks before disposing streams, but log only the original reason.
            await Task.WhenAll(send,receive);
            Console.Error.WriteLine($"Relay stage={stage} duration_ms={elapsed.ElapsedMilliseconds} end={await first}");
        }
    }
 }

 // A private switchboard. No screen/PIN handling. Only paired certificates
 // can occupy one waiting slot each; a viewer cannot name an arbitrary target.
 internal sealed class Hub:IDisposable {
    readonly X509Certificate2 identity;
    readonly Dictionary<string,string> directory;
    readonly bool allowAnyClient;
    readonly Dictionary<string,Port> waiting=new Dictionary<string,Port>();
    readonly HashSet<TcpClient> leases=new HashSet<TcpClient>();
    readonly TcpListener server;
    readonly Meeting meeting;
    readonly object state=new object();
    bool closed;
    internal int PortNumber=>((IPEndPoint)server.LocalEndpoint).Port;
    internal int Waiting {get{lock(state)return waiting.Count;}}
        internal Hub(X509Certificate2 cert,IPAddress address,int port,IEnumerable<string> permitted,bool udp=true){
        identity=cert;
        var entries=permitted.Select(x=>x.Trim().ToUpperInvariant()).Where(x=>x.Length>0).ToArray();
        allowAnyClient=entries.Any(x=>x=="*");
        directory=entries.Where(x=>x!="*").ToDictionary(x=>x,KeyMaterial.Identity);
        if((!allowAnyClient&&(directory.Count<2||directory.Values.Distinct().Count()!=directory.Count))||
           directory.Keys.Any(s=>s.Length!=64||!s.All(Uri.IsHexDigit)))throw new InvalidDataException("Check allowed certificate list");
        if(!udp)throw new InvalidOperationException("UDP matching required");
        server=new TcpListener(address,port){ExclusiveAddressUse=true};
        server.Start(32);
        try{meeting=new Meeting(address,PortNumber);}
        catch{server.Stop();throw;}
        Task.Run(Accept);
    }
    sealed class Port:IDisposable {
        public TcpClient Peer;
        public string Digest;
        public SslStream Pipe;
        public readonly TaskCompletionSource<bool> Paired=new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        public void Dispose(){Peer.Close();Pipe?.Dispose();}
    }
    async Task Accept(){
        while(true){
            TcpClient peer;
            try{peer=await server.AcceptTcpClientAsync();}
            catch(ObjectDisposedException){return;}
            catch(SocketException){return;}
            lock(state){
                if(closed||leases.Count>=96){peer.Close();continue;}
                leases.Add(peer);
            }
            _=Task.Run(()=>Handle(peer));
        }
    }
    async Task Handle(TcpClient peer){
        string id=null;
        string stage="handshake";
        using(var entry=new Port{Peer=peer}){
            try{
                peer.NoDelay=true;
                peer.ReceiveTimeout=6000;peer.SendTimeout=6000;
                entry.Pipe=new SslStream(peer.GetStream(),false,(s,leaf,chain,error)=>{
                    if(leaf==null)return false;
                    using(var cert=new X509Certificate2(leaf)){
                        if(DateTime.UtcNow>=cert.NotAfter.ToUniversalTime()||DateTime.UtcNow<cert.NotBefore.ToUniversalTime())return false;
                    }
                    var digest=KeyMaterial.Hex(leaf.GetRawCertData());
                    entry.Digest=digest;
                    if(allowAnyClient){id=KeyMaterial.Identity(digest);return true;}
                    return directory.TryGetValue(digest,out id);
                });
                var io=entry.Pipe;
                // The relay authenticates itself with its pinned server
                // certificate. Client identities are self-signed per device,
                // so attended pairing is completed by device code, PIN and
                // host consent instead of OS trust-store client validation.
                // Request the client certificate. The callback below enforces
                // the relay whitelist, so a server-only handshake leaves the
                // peer certificate null and rejects every private member.
                io.AuthenticateAsServer(identity,true,SslProtocols.Tls12,false);
                stage="pairing";
                var reader=new BinaryReader(io,Encoding.ASCII,true);
                int kind=reader.ReadByte();
                // Presence never consumes a waiting match. Require the full peer certificate digest.
                if(kind==5 && id!=null && entry.Digest!=null){
                    int count=reader.ReadByte();
                    if(count<1||count>128)return;
                    var result=new byte[count];
                    for(int i=0;i<count;i++){
                        string key=Encoding.ASCII.GetString(reader.ReadBytes(64));
                        if(key.Length!=64||!key.All(Uri.IsHexDigit))return;
                        lock(state){
                            if(waiting.TryGetValue(KeyMaterial.Identity(key),out var p)&&p.Digest==key)
                                result[i]=1;
                        }
                    }
                    io.Write(result,0,count);
                    return;
                }
                if(kind!=3&&kind!=4)return;
                kind-=2;
                string dest=Encoding.ASCII.GetString(reader.ReadBytes(9));
                if(id==null||entry.Digest==null||dest.Length!=9||!dest.All(char.IsDigit))return;
                if(kind==1&&dest==id){
                    lock(state){
                        if(closed||waiting.ContainsKey(id))return;
                        waiting[id]=entry;
                    }
                    await Task.WhenAny(entry.Paired.Task,Task.Delay(20000));
                    lock(state){
                        if(waiting.TryGetValue(id,out var current)&&current==entry){
                            waiting.Remove(id);return;
                        }
                    }
                    await entry.Paired.Task;
                }else if(kind==2&&(allowAnyClient||dest!=id)){
                    Port target;
                    lock(state){
                        if(!waiting.TryGetValue(dest,out target))return;
                        waiting.Remove(dest);
                    }
                    try{
                        stage="punch";
                        using(var pair=new Meeting.Pair(meeting))
                        using(var deadline=new CancellationTokenSource(TimeSpan.FromSeconds(35)))
                        using(deadline.Token.Register(peer.Close))
                        using(deadline.Token.Register(target.Peer.Close)){
                            Match(target,pair.First.Key,entry.Digest);
                            Match(entry,pair.Second.Key,target.Digest);
                            var hostOffer=await Offer(target.Pipe);
                            var viewerOffer=await Offer(io);
                            await io.WriteAsync(hostOffer,0,hostOffer.Length);
                            await target.Pipe.WriteAsync(viewerOffer,0,viewerOffer.Length);
                            var ready=await ReadExactly(target.Pipe,4);
                            if(Encoding.ASCII.GetString(ready)!="QGO1")return;
                            await io.WriteAsync(ready,0,ready.Length);
                            // Wait for the viewer to consume READY. EOF is normal.
                            // No further bytes from either party are forwarded.
                            await io.ReadAsync(new byte[1],0,1);
                        }
                    }finally{target.Paired.TrySetResult(true);}
                }
            }catch(Exception e){Console.Error.WriteLine($"Relay stage={stage} error={e.GetType().Name}");}
            finally{
                lock(state){
                    leases.Remove(peer);
                    if(id!=null&&waiting.TryGetValue(id,out var item)&&item==entry)waiting.Remove(id);
                }
            }
        }
    }
    static void Match(Port recipient,Ticket ticket,string peerDigest){
        recipient.Pipe.WriteByte(3);
        ticket.Supply(recipient.Pipe);
        var fingerprint=Encoding.ASCII.GetBytes(peerDigest);
        recipient.Pipe.Write(fingerprint,0,fingerprint.Length);
    }
    static async Task<byte[]> ReadExactly(Stream stream,int length){
        var data=new byte[length];
        for(int offset=0;offset<length;){
            var n=await stream.ReadAsync(data,offset,length-offset);
            if(n==0)throw new EndOfStreamException();
            offset+=n;
        }
        return data;
    }
    static async Task<byte[]> Offer(Stream stream){
        var offer=await ReadExactly(stream,100);
        if(Encoding.ASCII.GetString(offer,0,4)!="ADQ1")throw new InvalidDataException();
        // One probe nonce and one optional numeric address. Do not accept
        // arbitrary payload after the address or another offer.
        string address=Encoding.ASCII.GetString(offer,36,64).TrimEnd('\0');
        if(address.Length!=0&&(!IPEndPoint.TryParse(address,out var ep)||ep.Port<1024))
            throw new InvalidDataException();
        return offer;
    }
    public void Dispose(){
        TcpClient[] clients;
        lock(state){
            if(closed)return;
            closed=true;server.Stop();meeting?.Dispose();
            foreach(var slot in waiting.Values)slot.Paired.TrySetResult(false);
            clients=leases.ToArray();
            waiting.Clear();
        }
        foreach(var peer in clients)peer.Close();
    }
 }
}
